import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  ACT_LABEL, CARD_AGENT, CUSTOM_REVIEW_PRESET, agentName, ago, alertGate, approveConfirmPlan, badge, bulkPlan, bytes, canDismissConfirmModal, cardState, cleanLine, cleanPlan, clock, confirmModalState, confirmModalStep, deviceName, exhausted, gates,
  giveTo, givenRows, headline, healthLine, presetDirection, radarRows, reviewNoteFor, tidiedText, tidyGate, tidyText, healthRows, hostOf, isDone, isKernelOffer, orcaState, phaseLabel, phaseTone, quotaText, rows, setupView, sheet,
  stats, sweepView, vesselLine,
  type CardView, type CleanPreview, type DeviceAlert, type GivenCard, type Offer, type RadarItem, type ReviewPresetOption, type SetupItem, type Spent, type TeamAsk,
} from './home-logic.ts';
import { renderReviewVisibility } from './home-dom.ts';
import { sourceNotice, taskDescription, taskQueue } from './home-queue.ts';
import type { HealthView } from './panel-logic.ts';

const NOW = 1_800_000_000;

function card(overrides: Partial<CardView> = {}): CardView {
  return {
    scope: 'fixture-a', run_id: 'run-a', project: 'alpha', work_id: 'wk-20261204-1000-aaaa', goal: '改登录页的报错文案', prompt: null,
    criteria: ['npm', 'test'], agent: 'codex', phase: 'working', step: null, attention: 'quiet',
    advice: null, risk: null, reason: null, note: null, worktree: '/w/bridge-wk', checked: null,
    said: null, updated_at: NOW - 30, ...overrides,
  };
}

function offer(overrides: Partial<Offer> = {}): Offer {
  return {
    project_id: 'alpha', work_id: 'wk-20261204-1100-bbbb', repo: 'team/alpha',
    branch: 'handback/me/wk-20261204-1100-bbbb', goal: '把导出按钮挪到右上角', prompt: '把导出按钮挪到右上角',
    criteria: ['npm', 'test'], to_member: 'me', ...overrides,
  };
}

const passed = (files = [{ path: 'src/a.ts', insertions: 3, deletions: 1 }], testConfig: string[] = []) => ({
  commit: 'c'.repeat(40), exit_code: 0, passed: true, files, output_sha256: 'f'.repeat(64),
  tail: 'ok', test_config: testConfig, at: NOW - 10,
});

test('the manual review controls stay visible while waiting without a report', () => {
  const waiting = card({
    kind: 'review', phase: 'waiting',
    review: {
      reviewer: 'me', head_sha: '1'.repeat(40), base_sha: '0'.repeat(40),
      verdict: null, text: '', at: NOW, sent: false, refused: false,
    },
  });
  const elements = new Map([
    ['home-review-box', { hidden: true }],
    ['home-review-text', { hidden: false }],
    ['home-review-manual', { hidden: true }],
  ]);
  const view = sheet(waiting, NOW);
  assert.equal(view.review, null);
  renderReviewVisibility((id) => elements.get(id)!, waiting, view);
  assert.equal(elements.get('home-review-box')!.hidden, false);
  assert.equal(elements.get('home-review-manual')!.hidden, false);
  assert.equal(elements.get('home-review-text')!.hidden, true);
});

test('labels, tones, names and time', () => {
  assert.equal(phaseLabel('ready'), '可以交回');
  assert.equal(phaseTone('failed'), 'red');
  assert.equal(isDone(card({ phase: 'merged' })), true);
  assert.equal(isDone(card()), false);
  assert.deepEqual(['codex', 'claude', 'gemini', ''].map(agentName), ['Codex', 'Claude', 'Gemini', '智能体']);
  assert.deepEqual([NOW + 5, NOW - 59, NOW - 60, NOW - 3599, NOW - 3600, NOW - 86400].map((at) => ago(at, NOW)),
    ['刚刚', '刚刚', '1 分钟前', '59 分钟前', '1 小时前', '1 天前']);
  assert.equal(isKernelOffer(offer()), true);
  assert.equal(isKernelOffer(offer({ branch: 'main' })), false);
});

test('waiting for you: errors first, then your cards by time, then offers not started yet', () => {
  const cards = [
    card({ work_id: 'quiet', attention: 'quiet' }),
    card({ work_id: 'unseen', attention: 'unseen', phase: 'returned' }),
    card({ work_id: 'old', attention: 'you', phase: 'waiting', advice: 'open_orca', risk: 'safe', note: '它在 Orca 里等你', updated_at: NOW - 900 }),
    card({ work_id: 'new', attention: 'you', phase: 'ready', advice: 'hand_back', risk: 'safe', reason: '验收通过，改了 1 个文件', updated_at: NOW - 60 }),
    card({ work_id: 'broken', attention: 'error', phase: 'broken', advice: 'retry', note: '推送失败', updated_at: NOW - 4000 }),
    card({ work_id: 'risky', attention: 'you', phase: 'ready', advice: 'hand_back', risk: 'risky', reason: '改了验收命令所在的文件：package.json', updated_at: NOW - 70 }),
    card({ work_id: 'failed', attention: 'you', phase: 'failed', advice: 'nudge', risk: 'safe', updated_at: NOW - 80 }),
    card({ work_id: 'unknown', attention: 'you', phase: 'working', advice: null, updated_at: NOW - 90 }),
  ];
  const started = offer({ work_id: 'new' });
  const legacy = offer({ work_id: 'wk-legacy', branch: 'review/x' });
  const list = gates(cards, [started, offer(), legacy], NOW);
  assert.deepEqual(list.map((gate) => gate.workId), ['broken', 'new', 'risky', 'failed', 'unknown', 'old', 'wk-20261204-1100-bbbb', 'wk-legacy']);
  const [broken, ready, risky, failed, unknown, waiting, fresh, old] = list;
  assert.equal(broken.error, true);
  assert.equal(broken.line, '推送失败');
  assert.equal(broken.bulk, false);
  assert.equal(ready.label, '交回');
  assert.equal(ready.bulk, true);
  assert.equal(ready.source, 'Orca · Codex');
  assert.equal(ready.since, '1 分钟前');
  assert.equal(risky.bulk, false);
  assert.match(risky.why, /先点开看/);
  assert.equal(failed.bulk, true);
  assert.equal(failed.line, '验收没过');
  assert.equal(unknown.act, 'open_orca');
  assert.equal(waiting.line, '它在 Orca 里等你');
  assert.equal(waiting.bulk, false);
  assert.equal(fresh.kind, 'offer');
  assert.equal(fresh.act, 'accept');
  const accepted = gates([], [{ ...offer(), accepted: true }], NOW)[0];
  assert.equal(accepted.act, 'start');
  assert.equal(accepted.bulk, false);
  assert.equal(fresh.line, '验收命令：npm test');
  assert.equal(fresh.since, '');
  assert.equal(old.act, 'workbench');
  assert.equal(old.label, ACT_LABEL.workbench);
  assert.equal(old.line, '验收条件：npm；test');

  const cleanups = gates([], [], NOW, [
    { id: 'c1', targets: [{ path: '/data/a.bin' }, { path: '/data/b.bin' }] },
    { id: 'c2', targets: [{ path: '/data/x.bin' }] },
    { id: 'c3', targets: [] },
  ]);
  assert.deepEqual(cleanups.map((gate) => [gate.kind, gate.act, gate.title, gate.line]), [
    ['clean', 'clean', '舰艇请你清理 2 个文件', '/data/a.bin 等 2 个'],
    ['clean', 'clean', '舰艇请你清理 1 个文件', '/data/x.bin'],
    ['clean', 'clean', '舰艇请你清理 0 个文件', ''],
  ]);
  // 清理请求在首页的抽屉里看清单再定，不再跳去旧版工作台。
  assert.equal(cleanups[0].label, '看清单');
  assert.doesNotMatch(cleanups[0].why, /工作台/);
  assert.equal(cleanups[0].bulk, false);

  const plan = bulkPlan(list);
  assert.deepEqual(plan, { count: 2, skipped: 1, summary: '交回 1 件，让 1 件接着改' });
  assert.deepEqual(bulkPlan(list.filter((gate) => gate.act !== 'nudge')).summary, '交回 1 件');
  assert.deepEqual(bulkPlan([]), { count: 0, skipped: 0, summary: '' });

  const numbers = stats(cards, list);
  assert.deepEqual(numbers, { gates: 8, doing: 7, back: 1, broken: 1, alerts: 0, severe: false });
  assert.equal(badge(list), '8');
  assert.equal(badge([]), '');
});

test('the quota: cards stopped on it, when it comes back, and what the local page says', () => {
  const today = new Date(NOW * 1000);
  const local = (days: number, hour: number, minute: number) =>
    Math.floor(new Date(today.getFullYear(), today.getMonth(), today.getDate() + days, hour, minute).getTime() / 1000);
  const morning = local(0, 9, 0);
  const until = local(0, 14, 20);
  assert.equal(clock(until, morning), '14:20');
  assert.equal(clock(local(1, 9, 5), morning), '明天 09:05');
  const later = new Date(local(3, 0, 0) * 1000);
  assert.equal(clock(local(3, 0, 0), morning), `${later.getMonth() + 1}月${later.getDate()}日 00:00`);

  const hold = { until, resume_at: until + 5, tries: 0, resumed_at: 0, line: "You've hit your usage limit." };
  const auto = card({ work_id: 'auto', phase: 'waiting', note: '额度用完，14:20 恢复，到时候自动接着做', quota: hold });
  const handed = card({ work_id: 'handed', phase: 'waiting', attention: 'you', advice: 'nudge', risk: 'safe',
    reason: '额度又用完了（14:20 恢复）：已经自动接着做了 3 次，交给你', quota: { ...hold, resume_at: null, tries: 3 } });
  const resumed = card({ work_id: 'resumed', quota: { ...hold, resume_at: null, tries: 1, resumed_at: morning - 60 } });
  const claude = card({ work_id: 'claude', agent: 'claude', phase: 'waiting', attention: 'you', advice: 'nudge', risk: 'safe',
    quota: { ...hold, until: null, resume_at: null } });
  const all = [auto, handed, resumed, claude];

  // 到点舰桥自己接着做的写「等额度恢复」；交给你的照旧是「等你」。
  assert.deepEqual(cardState(auto), { label: '等额度恢复', tone: 'blue' });
  assert.deepEqual(rows(all, 'doing', morning).map((row) => [row.workId, row.state, row.tone]), [
    ['auto', '等额度恢复', 'blue'], ['handed', '等你', 'orange'], ['resumed', '在做', 'green'], ['claude', '等你', 'orange']]);
  assert.deepEqual([sheet(auto, morning).state, sheet(auto, morning).tone], ['等额度恢复 · 额度用完，14:20 恢复，到时候自动接着做', 'blue']);

  // 只有交给你的进「等你拍板」：恢复了再点「让它接着改」，不进「全部按推荐」。
  const list = gates(all, [], morning);
  assert.deepEqual(list.map((gate) => gate.workId), ['handed', 'claude']);
  assert.equal(list[0].label, '让它接着改');
  assert.equal(list[0].line, '额度又用完了（14:20 恢复）：已经自动接着做了 3 次，交给你');
  assert.match(list[0].why, /额度恢复了再点/);
  assert.deepEqual(list.map((gate) => gate.bulk), [false, false]);
  assert.equal(bulkPlan(list).count, 0);

  // 用完了不派新卡：只认说了恢复时间、还没到的。
  assert.equal(CARD_AGENT, 'codex');
  assert.equal(exhausted(all, 'codex', morning), until);
  assert.equal(exhausted(all, 'codex', until), null);
  assert.equal(exhausted(all, 'claude', morning), null);
  assert.equal(exhausted([resumed], 'codex', morning), null);
  assert.equal(exhausted([{...handed,paused:true},{...handed,missing:true},
    {...handed,quota:{...handed.quota!,slot_reset:true}}], 'codex', morning),null);
  assert.equal(quotaText([{ ...handed, paused:true }],morning),'智能体没说用完');

  assert.equal(quotaText([], morning), '智能体没说用完');
  assert.equal(quotaText([resumed], morning), '智能体没说用完');
  assert.equal(quotaText(all, morning),
    'Claude 用完，它没说几点恢复；1 张卡等你点「让它接着改」。Codex 用完，14:20 恢复；1 张卡到点自动接着做，1 张卡等你点「让它接着改」');
  assert.equal(quotaText([handed], until + 60), 'Codex 已到预计恢复时间，待核实；1 张卡等你点「让它接着改」');
  assert.match(quotaText([{ ...handed, missing: true }], morning), /失联.*未知/);
});

test('cards for others: review and merge asks, review cards and work sent back by a review', () => {
  const head = '1'.repeat(40);
  const asks: TeamAsk[] = [
    { kind: 'review', project: 'alpha', work_id: 'wk-a', goal: '把导出按钮挪到右上角', worker: 'bob', reviewer: null, tier: 'standard', head_sha: head },
    { kind: 'merge', project: 'alpha', work_id: 'wk-b', goal: '修文件名', worker: 'bob', reviewer: 'me', tier: 'standard', head_sha: head },
    { kind: 'merge', project: 'alpha', work_id: 'wk-c', goal: '自己的小卡', worker: 'dan', reviewer: null, tier: 'light', head_sha: head },
  ];
  assert.deepEqual(gates([], [], NOW, [], [], asks).map((gate) => [gate.kind, gate.act, gate.label, gate.line, gate.bulk, gate.source]), [
    ['review', 'review', '让智能体审一遍', 'bob 交回了，请你审一次', false, '舰艇 · 请你审查'],
    ['merge', 'merge', '合并', 'me 审查过了，测试也过了', false, '舰艇 · 可以合并'],
    ['merge', 'merge', '合并', 'dan 交回了，测试过了', false, '舰艇 · 可以合并'],
  ]);
  // 这次交回已经在本机审着：看审查卡自己的金卡，照它的建议推荐。
  const reviewing = card({
    work_id: 'wk-a', kind: 'review', worker: 'bob', phase: 'ready', attention: 'you', advice: 'pass', risk: 'safe', reason: '它审完了，建议通过',
    review: { reviewer: 'me', head_sha: head, base_sha: '0'.repeat(40), verdict: 'pass', text: '看了 diff。\n结论：通过', at: NOW - 60, sent: false, refused: false },
  });
  const mine = gates([reviewing], [], NOW, [], [], asks);
  assert.deepEqual([mine[0].kind, mine[0].title, mine[0].act, mine[0].other, mine[0].source, mine[0].bulk],
    ['card', '审查「改登录页的报错文案」', 'pass', '看报告', 'Orca · Codex 审完了', false]);
  assert.equal(mine.filter((gate) => gate.kind === 'review').length, 0);
  assert.deepEqual(cardState(reviewing), { label: '审查写好了', tone: 'orange' });
  const drawer = sheet(reviewing, NOW);
  assert.equal(drawer.title, '审查「改登录页的报错文案」');
  assert.deepEqual(drawer.acts.map((act) => [act.act, act.label, act.primary]),
    [['pass', '通过', true], ['rework', '要改', false], ['open_orca', '在 Orca 里打开', false]]);
  assert.deepEqual([drawer.checks, drawer.passed, drawer.steps, drawer.summary], [[], '', [], null]);
  assert.deepEqual(drawer.review, { title: '它写的审查报告', meta: '它建议：通过 · 1 分钟前', text: '看了 diff。\n结论：通过' });
  assert.match(drawer.given.map((line) => line.text).join('|'), /bob 交回的提交 11111111/);
  assert.match(drawer.bounds[0].text, /只读/);
  assert.match(drawer.actual, /报告写好了/);
  // 它建议要改：「要改」在前。舰艇没收报告：只交结论。
  const rework = sheet({ ...reviewing, advice: 'rework', review: { ...reviewing.review!, verdict: 'fail' } }, NOW);
  assert.deepEqual(rework.acts.slice(0, 2).map((act) => [act.label, act.primary]), [['通过', false], ['要改', true]]);
  const refused = sheet({ ...reviewing, review: { ...reviewing.review!, refused: true } }, NOW);
  assert.deepEqual(refused.acts.slice(0, 2).map((act) => act.label), ['只交结论：通过', '只交结论：要改']);
  // 交了：进「交回了」那一栏，写你定的结论。
  const sent: CardView = { ...reviewing, phase: 'returned', attention: 'quiet', advice: null, review: { ...reviewing.review!, sent: true, verdict: 'fail' } };
  assert.deepEqual(cardState(sent), { label: '审查交了 · 要改', tone: 'muted' });
  assert.equal(rows([sent], 'back', NOW)[0].title, '审查「改登录页的报错文案」');
  assert.match(sheet(sent, NOW).review!.meta, /^你交的：要改/);
  assert.deepEqual(sheet(sent, NOW).acts, []);
  // 还在审：没报告；停了没交报告：推荐去 Orca 看。
  const working: CardView = { ...reviewing, phase: 'working', attention: 'quiet', advice: null, review: { ...reviewing.review!, text: '', verdict: null } };
  assert.deepEqual(cardState(working), { label: '在审', tone: 'green' });
  assert.deepEqual([sheet(working, NOW).review, sheet(working, NOW).actual], [null, '还在审。它只读，不改文件。']);
  const stopped: CardView = { ...working, phase: 'waiting', attention: 'you', advice: 'open_orca', note: '它停了，还没交审查报告' };
  assert.deepEqual(sheet(stopped, NOW).acts.map((act) => act.act), ['open_orca']);
  assert.equal(gates([stopped], [], NOW)[0].source, 'Orca · Codex 在审');
  // 做活的卡：交回了等审查；审查要改退回来，带着意见。
  assert.deepEqual(cardState(card({ phase: 'returned', awaiting: 'alice' })), { label: '等审查', tone: 'blue' });
  const back = card({
    phase: 'failed', attention: 'you', advice: 'nudge', risk: 'safe', note: 'alice 审查要改',
    review: { reviewer: 'alice', head_sha: head, base_sha: '', verdict: 'fail', text: '文件名没转义', at: NOW - 120, sent: false, refused: false },
  });
  assert.deepEqual(cardState(back), { label: '审查要改', tone: 'orange' });
  assert.deepEqual(sheet(back, NOW).review, { title: 'alice 说要改', meta: '2 分钟前', text: '文件名没转义' });
  assert.equal(sheet(card({ review: { ...back.review!, verdict: 'pass' } }), NOW).review, null);
  // 进展进没进讨论：舰艇没收的标出来。
  const noted = sheet(card({ progress: [{ text: '加了转义', at: NOW - 30, team: 'kept' }, { text: '在改', at: NOW - 20, team: 'posted' }] }), NOW);
  assert.deepEqual(noted.notes.map((note) => note.when), ['刚刚 · 已到原卡', '刚刚 · 舰艇没收，只在本机']);
  const queued = sheet(card({ progress: [{ text:'进展', at:NOW, team:'checking' }],
    summary:{ text:'说明', at:NOW, team:'unconfirmed' } }), NOW);
  assert.match(queued.notes[0].when, /正在核对回执，不会重发/);
  assert.match(queued.summary!.when, /未找到匹配回执，请核对原卡讨论/);
});

test('used-up worktrees are offered for cleanup and the radar shows three lines', () => {
  const spent = (goal: string, kept: string | null = null): Spent => ({ scope:'a', project:'alpha', key:'run', head:'a'.repeat(40), work_id: 'wk-x', goal, kind: 'work', worktree: '/w/x', kept });
  assert.equal(tidyGate(null), null);
  assert.equal(tidyGate({ ready: [], kept: [], checked_at: 0 }), null);
  const view = {
    ready: [spent('把导出按钮挪到右上角'), spent('修文件名的转义'), spent('补一页使用说明')],
    kept: [spent('给表格加排序', '有没提交的改动')],
    checked_at: NOW,
  };
  const gate = tidyGate(view)!;
  assert.deepEqual([gate.kind, gate.title, gate.line, gate.label, gate.bulk, gate.act], [
    'tidy', '清理 3 棵用完的工作树', '「把导出按钮挪到右上角」「修文件名的转义」 等 3 棵：卡都合并了、审查都交了', '清理', false, 'tidy']);
  assert.equal(tidyGate({ ...view, ready: [spent('一个特别特别特别特别长的卡的目标写不下')] })!.line,
    '「一个特别特别特别特别长的卡的目标…」：卡都合并了、审查都交了');
  // 排在「等你拍板」最后。
  assert.equal(gates([], [], NOW, [{ id: 'c1', targets: [] }], [], [], view).at(-1)?.kind, 'tidy');
  assert.equal(tidyText(null), '在查');
  assert.equal(tidyText({ ready: [], kept: [], checked_at: NOW }), '没有用完的');
  assert.equal(tidyText(view), '3 棵用完了，可以清理；1 棵留着：有没提交的改动');
  assert.equal(tidyText({ ...view, ready: [] }), '1 棵留着：有没提交的改动');
  assert.equal(tidiedText({ removed: 2, kept: [] }), '清理了 2 棵工作树');
  assert.equal(tidiedText({ removed: 0, kept: ['「给表格加排序」有没提交的改动'] }), '一棵都没清；1 棵没动：「给表格加排序」有没提交的改动');

  const item = (id: string, published_at: string, summary = '一句摘要'): RadarItem =>
    ({ source: 'feed', id, title: '标题' + id, summary, url: 'https://news.example/' + id, published_at });
  const when = new Date('2026-12-04T01:00:00Z');
  const day = `${when.getMonth() + 1}月${when.getDate()}日`;
  const rows = radarRows([item('1', '2026-12-04T01:00:00Z'), item('2', 'bad'), item('3', '2026-12-04T01:00:00Z', ''), item('4', 'x')]);
  assert.equal(rows.length, 3);
  assert.deepEqual(rows[0], { key: 'radar:feed:1', title: '标题1', sub: `一句摘要 · feed · ${day}`, url: 'https://news.example/1' });
  assert.equal(rows[1].sub, '一句摘要 · feed');
  assert.equal(rows[2].sub, `feed · ${day}`);
  assert.equal(radarRows([item('5', 'x', '长'.repeat(80))])[0].sub, '长'.repeat(60) + '… · feed');
});

test('a leading @member gives the card to someone else', () => {
  assert.deepEqual(giveTo('@bob 把导出按钮挪到右上角'), { member: 'bob', goal: '把导出按钮挪到右上角' });
  assert.deepEqual(giveTo('  @alice.w   改两行\n再说明一下 '), { member: 'alice.w', goal: '改两行\n再说明一下' });
  assert.equal(giveTo('把 @bob 写在中间'), null);
  assert.equal(giveTo('@bob'), null);
  assert.equal(giveTo('@ bob 目标'), null);
  assert.equal(giveTo('@-bob 目标'), null);
});

test('the given tab says how far each card got', () => {
  const card = (work_id: string, state: GivenCard['state'], extra: Partial<GivenCard> = {}): GivenCard =>
    ({ project: 'alpha', work_id, goal: work_id, to_member: 'bob', state, progress: null, review: null, ...extra });
  const given = [
    card('a', 'open'),
    card('b', 'doing', { progress: { text: '进展：加了 Esc 关闭弹窗', at: NOW - 180 } }),
    card('c', 'review'),
    card('d', 'rework', { review: { reviewer: 'me', head_sha: '1'.repeat(40), verdict: 'fail', text: '\n文件名没转义，导出的时候会把斜杠当成目录名\n结论：要改', at: NOW } }),
    card('e', 'merge'),
    card('f', 'merge'),
    card('g', 'merged'),
    card('h', 'checking'),
    card('i', 'reviewing'),
  ];
  const asks: TeamAsk[] = [
    { kind: 'review', project: 'alpha', work_id: 'c', goal: 'c', worker: 'bob', reviewer: null, tier: 'standard', head_sha: '1'.repeat(40) },
    { kind: 'merge', project: 'alpha', work_id: 'e', goal: 'e', worker: 'bob', reviewer: 'me', tier: 'standard', head_sha: '1'.repeat(40) },
  ];
  // 在本机审着的：「你在审」。
  assert.equal(givenRows([card('c', 'review')], [], NOW)[0].state, '你在审');
  assert.deepEqual(givenRows(given, asks, NOW).map((row) => [row.state, row.sub, row.act, row.label]), [
    ['等对方接', 'alpha · 给 bob', null, ''],
    ['在做', 'alpha · 给 bob · 进展：加了 Esc 关闭弹窗 · 3 分钟前', null, ''],
    ['等你审查', 'alpha · 给 bob', 'review', '让智能体审一遍'],
    ['在改', 'alpha · 给 bob · 你说要改：文件名没转义，导出的时候会把斜杠当成目录名', null, ''],
    ['可以合并', 'alpha · 给 bob', 'merge', '合并'],
    ['等合并', 'alpha · 给 bob', null, ''],
    ['已合并', 'alpha · 给 bob', null, ''],
    ['在交回', 'alpha · 给 bob', null, ''],
    ['在审查', 'alpha · 给 bob', null, ''],
  ]);
  // 你点「要改」时补的一句在报告最前面：这一行就写这一句。
  const said = givenRows([card('y', 'rework', { review: { reviewer: 'me', head_sha: '1'.repeat(40), verdict: 'fail',
    text: '审查人说：空字符串的情况单独写一条测试\n\n看了 diff，未发现问题。\n结论：通过\n\n（智能体建议通过，审查人定的是要改）', at: NOW } })], [], NOW)[0].sub;
  assert.equal(said, 'alpha · 给 bob · 你说要改：空字符串的情况单独写一条测试');
  const long = givenRows([card('x', 'doing', { progress: { text: '长'.repeat(60), at: NOW } })], [], NOW)[0].sub;
  assert.equal(long, `alpha · 给 bob · ${'长'.repeat(40)}… · 刚刚`);
});

test('the headline says what is waiting and what is running', () => {
  const none = { gates: 0, doing: 0, back: 0, broken: 0, alerts: 0, severe: false };
  assert.match(headline(null, none), /还没连上舰艇/);
  assert.match(headline({ connected: false, configured: false, projects: [], help: [] }, none), /还没连上舰艇/);
  assert.match(headline({ connected: false, configured: true, auth_expired: true, projects: [], help: [] }, none), /令牌失效/);
  const vessel = { connected: true, configured: true, projects: ['alpha'], help: [] };
  assert.equal(headline(vessel, { ...none, gates: 2, doing: 3 }), '2 件事等你拍板，3 张卡在做');
  assert.equal(headline(vessel, none), '没有等你拍板的事，没有在做的卡');
});

test('my cards split into doing and handed back', () => {
  const cards = [
    card({ work_id: 'a', phase: 'ready', advice: 'hand_back', risk: 'risky' }),
    card({ work_id: 'b', phase: 'merged', attention: 'unseen', agent: 'claude' }),
  ];
  const [doing] = rows(cards, 'doing', NOW);
  assert.equal(doing.state, '可以交回');
  assert.equal(doing.tone, 'orange');
  assert.equal(doing.risky, true);
  assert.equal(doing.label, '交回');
  assert.equal(doing.sub, 'alpha · Codex · 刚刚');
  const [back] = rows(cards, 'back', NOW);
  assert.equal(back.unseen, true);
  assert.equal(back.label, '');
  assert.equal(back.sub, 'alpha · Claude · 刚刚');
});

test('the task sheet before any verification', () => {
  const starting = sheet(card({ phase: 'starting', worktree: null }), NOW);
  assert.equal(starting.actual, '还没开工。');
  assert.deepEqual(starting.acts, []);
  assert.deepEqual(starting.steps, []);
  assert.equal(starting.said, null);
  assert.equal(starting.output, '');
  assert.equal(starting.checks[0].note, '停手后自动跑');
  assert.equal(starting.passed, '0 / 4');
  assert.deepEqual(starting.given.map((line) => line.note), ['目标', '验收命令，出卡时锁定', '项目和工作号']);
  assert.deepEqual(starting.bounds.map((line) => line.text), ['这台电脑上的文件和命令', '能推到舰艇，进不了主线']);
  assert.equal(starting.bounds[0].note, 'Orca 默认跳过确认');

  const working = sheet(card({ criteria: [] }), NOW);
  assert.match(working.actual, /还在做/);
  assert.equal(working.given[1].text, '没有');
  assert.deepEqual(working.acts, [{ act: 'open_orca', label: '在 Orca 里打开', primary: false }]);

  const verifying = sheet(card({ phase: 'verifying', note: '它停手了' }), NOW);
  assert.match(verifying.actual, /在验收/);
  assert.equal(verifying.checks[0].note, '在跑');
  assert.equal(verifying.state, '在验收 · 它停手了');
});

test('the task sheet after verification lists files and flags the test config', () => {
  const files = Array.from({ length: 23 }, (_, i) => ({ path: `src/f${i}.ts`, insertions: 2, deletions: 1 }));
  files[0] = { path: 'package.json', insertions: 1, deletions: 1 };
  const ready = sheet(card({
    phase: 'ready', advice: 'hand_back', risk: 'risky', prompt: '更长的说明', checked: passed(files, ['package.json']),
  }), NOW);
  assert.deepEqual(ready.given.map((line) => line.note), ['目标', '验收命令，出卡时锁定', '说明', '项目和工作号']);
  assert.equal(ready.files.length, 20);
  assert.equal(ready.more, 3);
  assert.deepEqual(ready.files[0], { path: 'package.json', stat: '+1 −1', risky: true });
  assert.equal(ready.files[1].risky, false);
  assert.equal(ready.actual, '改了 23 个文件，+45 −23，都已提交。');
  assert.match(ready.risk, /package\.json/);
  assert.deepEqual(ready.checks.map((check) => check.state), ['ok', 'ok', 'wait', 'wait']);
  assert.equal(ready.passed, '2 / 4');
  assert.deepEqual(ready.acts.map((act) => act.act), ['hand_back', 'verify', 'open_orca']);
  assert.equal(ready.acts[0].primary, true);
  assert.equal(ready.output, 'ok');

  const failedUnknown = sheet(card({ phase: 'failed', advice: 'nudge', checked: { ...passed(), passed: false, exit_code: null } }), NOW);
  assert.equal(failedUnknown.checks[0].note, '没过，退出码 未知');
  assert.equal(failedUnknown.checks[0].state, 'bad');
  const failed = sheet(card({ phase: 'failed', advice: 'nudge', checked: { ...passed(), passed: false, exit_code: 1 } }), NOW);
  assert.equal(failed.checks[0].note, '没过，退出码 1');
  assert.equal(failed.risk, '');

  const waiting = sheet(card({ phase: 'waiting', advice: 'open_orca' }), NOW);
  assert.deepEqual(waiting.acts.map((act) => act.act), ['open_orca', 'verify']);
});

test('two questions and a permission keep independent identities, delivery and session lifetime', () => {
  const run = card({ phase: 'waiting', attention: 'you', permission: true, round: 2, device: 'desk', observed_at: NOW,
    asks: [1,2].map(id => ({ id, what: {kind:'question',text:'问题 ' + id, options:[]}, at: NOW, reply:null })) });
  const list = gates([run], [], NOW);
  assert.deepEqual(list.map(g => g.act), ['answer', 'answer', 'open_orca']);
  assert(!list.some(g => g.bulk));
  run.asks![0].reply = { text:'答复一', sent:false, at:NOW, work_id:null, delivery:{outcome:'unknown'} };
  assert.deepEqual(gates([run], [], NOW).map(g => g.act), ['answer','open_orca']);
  assert.match(sheet(run, NOW).asks.find(a => a.id === 1)!.state, /送达未知/);
  assert.match(sheet(run, NOW).given.map(g => g.text).join('|'), /desk · 第 2 轮/);
  run.permission = false;
  run.missing = true;
  assert.equal(cardState(run).label, '原会话失联');
  assert.equal(gates([run], [], NOW).filter(g => g.label.includes('许可')).length, 0);
});

test('handing back shows where it is, and what was last said to the agent', () => {
  const returning = sheet(card({ phase: 'returning', step: 'test', checked: passed() }), NOW);
  assert.deepEqual(returning.steps.map((step) => step.state), ['done', 'done', 'now', 'todo', 'todo']);
  assert.equal(returning.checks[2].note, '在交回');
  const fresh = sheet(card({ phase: 'returning', step: null }), NOW);
  assert.equal(fresh.steps[0].state, 'now');

  const reviewPending = sheet(card({ phase: 'returned', step: 'return', receipt: false, awaiting: 'bob', checked: passed() }), NOW);
  assert.deepEqual(reviewPending.steps.map(step => step.state), ['done', 'done', 'done', 'now', 'todo']);
  assert.equal(reviewPending.checks[2].state, 'wait');
  assert.equal(reviewPending.passed, '2 / 4');
  const returned = sheet(card({ phase: 'returned', receipt: true, checked: passed() }), NOW);
  assert.deepEqual(returned.steps.map((step) => step.state), ['done', 'done', 'done', 'done', 'todo']);
  assert.equal(returned.checks[3].note, '等有合并权限的人');
  const web = { act: 'web', label: '在舰艇里看', primary: false };
  assert.deepEqual(returned.acts, [{ act: 'verify', label: '跟进主线并重验', primary: false }, web]);
  assert.deepEqual(reviewPending.acts,[web]);
  assert.deepEqual(sheet(card({ phase:'returned', worktree:null, receipt:true }), NOW).acts,[web]);

  const merged = sheet(card({ phase: 'merged', receipt: true, checked: passed() }), NOW);
  assert.ok(merged.steps.every((step) => step.state === 'done'));
  assert.equal(merged.passed, '4 / 4');
  assert.deepEqual(merged.acts,[web]);

  const long = 'x'.repeat(320);
  const sent = sheet(card({ said: { text: long, at: NOW - 120, delivery: { outcome: 'sent', request: 'r1' } } }), NOW);
  assert.equal(sent.said?.text.length, 301);
  assert.deepEqual([sent.said?.delivery, sent.said?.tone, sent.said?.when], ['已送到', 'green', '2 分钟前']);
  const refused = sheet(card({ said: { text: 'hi', at: NOW, delivery: { outcome: 'refused' } } }), NOW);
  assert.deepEqual([refused.said?.delivery, refused.said?.tone], ['没送到', 'red']);
  const unknown = sheet(card({ said: { text: 'hi', at: NOW, delivery: { outcome: 'unknown' } } }), NOW);
  assert.equal(unknown.said?.tone, 'orange');
  assert.match(unknown.said?.delivery ?? '', /去 Orca 看一眼/);
});

test('Orca in the sidebar and the one-click setup', () => {
  const item = (key: string, ok: boolean): SetupItem => ({ key, ok, text: key + (ok ? ' ok' : ' bad') });
  assert.deepEqual(orcaState(null, 0), { text: '在查', tone: 'muted' });
  assert.deepEqual(orcaState([item('error', false)], 0), { text: '查不到', tone: 'orange' });
  assert.deepEqual(setupView([item('error', false)]), { rows: [{ key: 'error', label: '状态', text: 'error bad', state: 'bad', fix: false }], summary: '查不到 Orca 的状态', fixable: false });
  assert.equal(orcaState([item('cli', false)], 0).text, '没装');
  assert.equal(orcaState([item('cli', true), item('running', false)], 0).text, '没开');
  assert.equal(orcaState([item('cli', true), item('running', true), item('hooks', false)], 0).text, '要配一下');
  assert.equal(orcaState([item('cli', true), item('running', true), item('hooks', true), item('repo', false)], 0).tone, 'orange');
  const healthy = [item('cli', true), item('running', true), item('hooks', true), item('repo', true), item('tools', false)];
  assert.deepEqual(orcaState(healthy, 2), { text: '2 张卡在这里做', tone: 'green' });
  assert.equal(orcaState(healthy, 0).text, '开着，没有卡');

  assert.deepEqual(setupView(null), { rows: [], summary: '在查 Orca…', fixable: false });
  const missing = setupView([item('cli', false)]);
  assert.equal(missing.fixable, false);
  assert.match(missing.summary, /没找到 Orca/);
  const closed = setupView([item('cli', true), item('running', false)]);
  assert.deepEqual([closed.summary, closed.fixable], ['1 项要配', true]);
  // 舰桥的工具没装：算一项要配，但不在「一键配好」里，要点它自己的按钮。
  const tools = setupView(healthy);
  assert.deepEqual([tools.summary, tools.fixable], ['1 项要配', false]);
  assert.deepEqual(tools.rows.map((row) => row.state), ['ok', 'ok', 'ok', 'ok', 'bad']);
  assert.equal(tools.rows[4].label, '舰桥的工具');
  assert.equal(tools.rows[4].fix, false);
  assert.equal(setupView([...healthy.slice(0, 4), { key: 'tools', ok: false, text: '还没装进 Codex', fix: true }]).rows[4].fix, true);
  assert.equal(setupView([{ key: 'tools', ok: true, text: '装好了', fix: true }]).rows[0].fix, false);
  const done = setupView([...healthy.slice(0, 4), item('tools', true), item('extra', true)]);
  assert.deepEqual([done.summary, done.fixable], ['都配好了', false]);
  assert.deepEqual(done.rows.map((row) => row.state), ['ok', 'ok', 'ok', 'ok', 'ok', 'ok']);
  assert.equal(done.rows[0].label, '命令行');
  assert.equal(setupView([{ key: 'cli', ok: true, text: '命令行：/usr/bin/orca' }]).rows[0].text, '/usr/bin/orca');
  assert.equal(done.rows[5].label, 'extra');
});

test('what the agent asked you and the cards it wants to open', () => {
  const asks = [
    { id: 1, what: { kind: 'question' as const, text: '导出用 CSV 还是 XLSX？', options: ['CSV', 'XLSX'] }, at: NOW - 120, reply: null },
    { id: 2, what: { kind: 'card' as const, goal: '请 bob 看一下样式', to: 'bob' }, at: NOW - 60, reply: null },
    { id: 3, what: { kind: 'card' as const, goal: '拆出导出测试', to: null }, at: NOW - 30, reply: null },
    { id: 4, what: { kind: 'question' as const, text: '要不要表头？', options: [] }, at: NOW - 500, reply: { text: '要', at: NOW - 400, sent: true, work_id: null } },
  ];
  // 它问了还在做，卡本身不等你：金卡只有它问你的话和它想出的卡。
  const busy = card({ work_id: 'busy', asks, updated_at: NOW - 10 });
  // 它停下等你回答：卡本身没有推荐动作，只出「它问你」那一张。
  const asking = card({
    work_id: 'asking', phase: 'waiting', attention: 'you', advice: null, reason: '它在等你回答：先做哪个？', updated_at: NOW - 20,
    asks: [{ id: 1, what: { kind: 'question', text: '先做哪个？', options: [] }, at: NOW - 25, reply: null }],
  });
  const list = gates([asking, busy], [], NOW);
  assert.deepEqual(list.map((gate) => [gate.workId, gate.kind, gate.ask]), [
    ['busy', 'ask', 1], ['busy', 'propose', 2], ['busy', 'propose', 3], ['asking', 'ask', 1],
  ]);
  const [question, toBob, toMe, plain] = list;
  assert.deepEqual([question.title, question.line, question.options, question.act, question.label, question.rec, question.bulk],
    ['导出用 CSV 还是 XLSX？', '卡：改登录页的报错文案', ['CSV', 'XLSX'], 'answer', '写回答…', false, false]);
  assert.equal(question.key, sheet(busy, NOW).asks.find(item => item.id === 1)?.key);
  assert.equal(question.source, 'Orca · Codex 问你');
  assert.equal(question.since, '2 分钟前');
  assert.deepEqual([toBob.title, toBob.label, toBob.other, toBob.rec], ['请 bob 看一下样式', '出卡给 bob', '不出', false]);
  assert.match(toBob.line, /它想请 bob 帮忙/);
  assert.match(toBob.why, /待接/);
  assert.equal(toMe.label, '出卡，交给 Orca');
  assert.match(toMe.why, /你的订阅/);
  assert.deepEqual(plain.options, []);
  assert.equal(bulkPlan(list).count, 0);
  assert.equal(badge(list), '4');

  const view = sheet({ ...busy, progress: [{ text: '第 1 步', at: NOW - 300 }, { text: '第 2 步', at: NOW - 100 }], summary: { text: '做完了', at: NOW - 5 } }, NOW);
  assert.deepEqual(view.asks.map((row) => [row.id, row.kind, row.state, row.tone, row.open]), [
    [4, 'question', '送过去了', 'green', false],
    [3, 'card', '等你点头', 'orange', true],
    [2, 'card', '等你点头', 'orange', true],
    [1, 'question', '等你回答', 'orange', true],
  ]);
  assert.equal(view.asks[0].reply, '你答：要');
  assert.equal(view.asks[1].label, '它想给你拆一张卡');
  assert.equal(view.asks[2].label, '它想请 bob 帮忙');
  assert.deepEqual(view.notes, [{ text: '第 2 步', when: '1 分钟前' }, { text: '第 1 步', when: '5 分钟前' }]);
  assert.deepEqual(view.summary, { text: '做完了', when: '刚刚' });

  const decided = sheet(card({ asks: [
    { id: 1, what: { kind: 'question', text: 'Q', options: [] }, at: NOW, reply: { text: 'A', at: NOW, sent: false, work_id: null } },
    { id: 2, what: { kind: 'card', goal: 'G', to: null }, at: NOW, reply: { text: '出了', at: NOW, sent: false, work_id: 'wk-20261204-1300-b0b0' } },
    { id: 3, what: { kind: 'card', goal: 'H', to: 'bob' }, at: NOW, reply: { text: '不出', at: NOW, sent: false, work_id: null } },
  ] }), NOW);
  assert.deepEqual(decided.asks.map((row) => [row.state, row.tone]), [
    ['没出', 'muted'], ['出了 · wk-20261204-1300-b0b0', 'green'], ['答了，它停手就送', 'blue'],
  ]);
  assert.deepEqual(gates([card({ asks: undefined })], [], NOW), []);
  const quiet = sheet(card(), NOW);
  assert.deepEqual([quiet.asks, quiet.notes, quiet.summary, quiet.used], [[], [], null, []]);
  const read = sheet(card({ used: [
    { kind: 'doc', path: 'alpha/docs/knowledge/copy.md', title: '界面文案规范', at: NOW - 120 },
    { kind: 'doc', path: 'alpha/docs/knowledge/untitled.md', title: '', at: NOW - 60 },
    { kind: 'skill', path: 'skills/copywriting@1.2.0', title: 'copywriting', at: NOW },
  ] }), NOW);
  assert.deepEqual(read.used, [
    { text: 'copywriting@1.2.0', note: 'Skill · 刚刚' },
    { text: 'alpha/docs/knowledge/untitled.md', note: '1 分钟前' },
    { text: '界面文案规范', note: 'alpha/docs/knowledge/copy.md · 2 分钟前' },
  ]);
});

test('device alerts wait for you after your cards, the severe ones first', () => {
  const alert = (overrides: Partial<DeviceAlert> = {}): DeviceAlert => ({
    id: 'a'.repeat(32), device: 'alice:desk', hub: false, kind: 'disk', level: 'warning', item: 'disk-1',
    since: NOW - 120, used_pct: 91.4, ...overrides,
  });
  assert.equal(deviceName('_vessel:host', true), '舰艇主机');
  assert.equal(deviceName('alice:desk', false), 'desk（alice）');
  assert.equal(deviceName('odd', false), 'odd');

  const warning = alertGate(alert(), NOW);
  assert.deepEqual([warning.key, warning.kind, warning.title, warning.line, warning.source, warning.since], [
    'alert:' + 'a'.repeat(32), 'alert', 'desk（alice）的磁盘用了 91%', '超过 90% 了。清出空间以后这条自己消失。', '舰艇 · 设备告警', '2 分钟前',
  ]);
  assert.deepEqual([warning.act, warning.label, warning.other, warning.rec, warning.bulk, warning.error], ['ack', '知道了', '看设备', false, false, false]);
  const host = alertGate(alert({ id: 'b'.repeat(32), device: '_vessel:host', hub: true, item: 'repos', level: 'critical', used_pct: 96 }), NOW);
  assert.deepEqual([host.title, host.error], ['舰艇主机的仓库盘用了 96%', true]);
  assert.match(host.line, /满了会写不进文件/);
  assert.equal(alertGate(alert({ kind: 'offline', item: 'connection', used_pct: null }), NOW).title, 'desk（alice）一刻钟没报到');
  assert.equal(alertGate(alert({ kind: 'service', item: 'sshd', level: 'critical', used_pct: null }), NOW).title, 'desk（alice）的服务 sshd 停了');
  assert.equal(alertGate(alert({ kind: 'device', item: 'health', used_pct: null }), NOW).title, 'desk（alice）报上来的状态不是在线');

  const waiting = card({ work_id: 'wk-20261204-0900-cccc', attention: 'you', advice: 'hand_back', risk: 'safe', phase: 'ready' });
  const list = gates([waiting], [offer()], NOW, [{ id: 'c1', targets: [{ path: '/tmp/x' }] }],
    [alert(), alert({ id: 'b'.repeat(32), level: 'critical', since: NOW - 600 })]);
  assert.deepEqual(list.map((gate) => gate.kind), ['alert', 'card', 'alert', 'offer', 'clean']);
  assert.deepEqual(list.filter((gate) => gate.kind === 'alert').map((gate) => gate.error), [true, false]);
  assert.deepEqual(bulkPlan(list).count, 1, 'device alerts are never approved in bulk');
  const numbers = stats([waiting], list);
  assert.deepEqual([numbers.gates, numbers.alerts, numbers.severe], [5, 2, true]);
  assert.equal(ACT_LABEL.ack, '知道了');
});

test('settings drawers: vessel state, clean whitelist and its checks', () => {
  assert.equal(hostOf('https://vessel.example.test:8791'), 'vessel.example.test:8791');
  assert.equal(hostOf('not a url'), 'not a url');
  const view = { connected: true, configured: true, endpoint: 'https://vessel.example.test', projects: [], help: [] };
  assert.deepEqual(vesselLine(null), { text: '没连上', tone: 'muted' });
  assert.deepEqual(vesselLine({ ...view, configured: false }), { text: '没连上', tone: 'muted' });
  assert.deepEqual(vesselLine({ ...view, auth_expired: true }), { text: '设备令牌失效了，填新的令牌再连一次', tone: 'red' });
  assert.deepEqual(vesselLine(view), { text: '已连上 · vessel.example.test', tone: 'green' });
  assert.deepEqual(vesselLine({ ...view, connected: false, endpoint: null }), { text: '连不上', tone: 'orange' });

  assert.deepEqual(cleanLine({ enabled: true, roots: ['/fixture/a', '/fixture/b'] }), { text: '允许清理 2 个目录', tone: 'green' });
  assert.deepEqual(cleanLine({ enabled: false, roots: ['/fixture/a'] }), { text: '没给', tone: 'muted' });
  assert.deepEqual(cleanPlan(true, ' /fixture/a \n\n/fixture/b\n/fixture/a'), { roots: ['/fixture/a', '/fixture/b'], error: '' });
  assert.deepEqual(cleanPlan(false, '  \n'), { roots: [], error: '' });
  assert.match(cleanPlan(true, ' \n ').error, /至少填一个目录/);
  assert.match(cleanPlan(true, Array.from({ length: 33 }, (_, i) => '/fixture/d' + i).join('\n')).error, /最多 32 个/);
  assert.equal(cleanPlan(false, '/fixture/a\nrelative/dir').error, '「relative/dir」不是绝对路径。');
  const home = ['~', 'fixture'].join('/');
  assert.equal(cleanPlan(true, home).error, `「${home}」不是绝对路径。`);
  // Windows 的盘符路径和网络共享也算绝对路径。
  const drive = ['D', ':', '\\', 'public'].join('');
  const slash = ['E', ':/', 'public'].join('');
  const share = ['\\\\', 'nas', '\\', 'public'].join('');
  assert.deepEqual(cleanPlan(true, [drive, slash, share].join('\r\n')), { roots: [drive, slash, share], error: '' });
});

test('settings drawers: health report rows and the clean request sheet', () => {
  const health = (overrides: Partial<HealthView> = {}): HealthView => ({
    enabled: true, error: null,
    preview: { status: 'online', disks: [{ used_pct: 96.2, used: 481 * 2 ** 30, total: 500 * 2 ** 30, free: 19 * 2 ** 30 }] },
    local: { logical_cpus: 4, memory_used_percent: 40, load_1m: 1.2 }, ...overrides,
  });
  assert.deepEqual(healthLine(health()), { text: '开着 · 连着舰艇时每分钟报一次', tone: 'green' });
  assert.deepEqual(healthLine(health({ error: '舰艇没响应' })), { text: '开着，这次没报上：舰艇没响应', tone: 'orange' });
  assert.deepEqual(healthLine(health({ enabled: false, error: '旧的' })), { text: '关着 · 现在什么都不报', tone: 'muted' });
  assert.deepEqual(healthRows(health()), [
    { label: '状态', value: '在线' }, { label: '主盘用了', value: '96%' },
    { label: '已用', value: '481 GB' }, { label: '总共', value: '500 GB' }, { label: '还剩', value: '19.0 GB' },
  ]);
  const odd = health({ preview: { status: 'degraded', disks: [{ used_pct: -52.9, used: -529, total: 1000, free: 1529 }] } });
  assert.deepEqual(healthRows(odd).map((row) => row.value), ['degraded', '—', '—', '—', '—']);
  assert.deepEqual(healthRows(health({ preview: { status: 'online', disks: [] } })).map((row) => row.value), ['在线', '—', '—', '—', '—']);
  assert.deepEqual([null, -1, Number.NaN, 0, 512, 1536, 150 * 2 ** 20, 2 ** 60].map(bytes),
    ['—', '—', '—', '0 B', '512 B', '1.5 KB', '150 MB', '1024 PB']);

  const target = (path: string) => ({ path, blake2b: 'a'.repeat(128) });
  const quiet: CleanPreview = { ticket: 't-1', offer: { id: 'c1', targets: [target('/fixture/public/a.bin')] } };
  const calm = sweepView(quiet);
  assert.deepEqual([calm.title, calm.tone, calm.files, calm.more, calm.notice, calm.confirm],
    ['舰艇请你清理 1 个文件', 'green', ['/fixture/public/a.bin'], 0, [], false]);
  assert.match(calm.state, /校验值对得上/);
  assert.equal(calm.hashes, '/fixture/public/a.bin\nBLAKE2b ' + 'a'.repeat(128));
  const many = Array.from({ length: 23 }, (_, i) => target(`/fixture/public/${i}.bin`));
  const risky = sweepView({ ticket: 't-2', offer: { id: 'c2', targets: many }, guard_warnings: [' 批量清理命中多步门卫预警 ', ''], requires_guard_confirm: true });
  assert.deepEqual([risky.tone, risky.files.length, risky.more, risky.confirm], ['orange', 20, 3, true]);
  assert.deepEqual(risky.notice, ['批量清理命中多步门卫预警', '点「清理」就算你确认了上面的提醒。']);
  assert.equal(risky.state, '核对过了，多步门卫有提醒');
  const bare = sweepView({ ...quiet, requires_guard_confirm: true });
  assert.deepEqual([bare.notice, bare.confirm, bare.tone], [['多步门卫要你再确认一次，点「清理」就算确认了。'], true, 'orange']);
  const warned = sweepView({ ...quiet, guard_warnings: ['留意路径'] });
  assert.deepEqual([warned.notice, warned.confirm, warned.tone], [['留意路径'], false, 'orange']);
});

const REVIEW_PRESETS: readonly ReviewPresetOption[] = [
  { value: '交付符合预期，验收通过', label: '✓ 预设：交付符合预期，验收通过' },
  { value: '结论不够完整，请补充具体代码位置与验证结果', label: '✕ 打回预设：结论不够完整，请补充代码位置与验证结果' },
];

test('reviewNoteFor blocks rejecting with an approve preset', () => {
  const picker = { selected: REVIEW_PRESETS[0].value, customText: '', presets: REVIEW_PRESETS };
  assert.equal(presetDirection(picker), 'approve');
  const result = reviewNoteFor(picker, 'reject');
  assert.equal(result.ok, false);
  if (!result.ok) {
    assert.equal(result.focus, 'custom');
    assert.equal(result.direction, 'approve');
    assert.match(result.reason, /打回/);
  }
});

test('reviewNoteFor blocks approving with a reject preset', () => {
  const picker = { selected: REVIEW_PRESETS[1].value, customText: '', presets: REVIEW_PRESETS };
  assert.equal(presetDirection(picker), 'reject');
  const result = reviewNoteFor(picker, 'approve');
  assert.equal(result.ok, false);
  if (!result.ok) {
    assert.equal(result.focus, 'select');
    assert.equal(result.direction, 'reject');
    assert.match(result.reason, /打回/);
  }
});

test('reviewNoteFor rejects empty custom note on reject and allows non-empty custom text', () => {
  const blank = reviewNoteFor({ selected: CUSTOM_REVIEW_PRESET, customText: '   \t  ', presets: REVIEW_PRESETS }, 'reject');
  assert.equal(blank.ok, false);
  if (!blank.ok) {
    assert.equal(blank.focus, 'custom');
    assert.equal(blank.direction, 'custom');
  }
  const filled = reviewNoteFor({ selected: CUSTOM_REVIEW_PRESET, customText: '  缺少边界测试  ', presets: REVIEW_PRESETS }, 'reject');
  assert.deepEqual(filled, { ok: true, note: '缺少边界测试', direction: 'custom' });
});

test('reviewNoteFor concatenates preset with supplemental text and honors fallback on approve', () => {
  const passWithExtra = reviewNoteFor({
    selected: REVIEW_PRESETS[0].value,
    customText: ' 已在隔离目录复验单测 ',
    presets: REVIEW_PRESETS,
  }, 'approve');
  assert.deepEqual(passWithExtra, {
    ok: true,
    note: '交付符合预期，验收通过（已在隔离目录复验单测）',
    direction: 'approve',
  });

  const rejectWithExtra = reviewNoteFor({
    selected: REVIEW_PRESETS[1].value,
    customText: '请补齐 review.rs:335 附近测试',
    presets: REVIEW_PRESETS,
  }, 'reject');
  assert.deepEqual(rejectWithExtra, {
    ok: true,
    note: '结论不够完整，请补充具体代码位置与验证结果（请补齐 review.rs:335 附近测试）',
    direction: 'reject',
  });

  const customApproveFallback = reviewNoteFor({
    selected: CUSTOM_REVIEW_PRESET,
    customText: '   ',
    presets: REVIEW_PRESETS,
  }, 'approve', '默认验收通过');
  assert.deepEqual(customApproveFallback, { ok: true, note: '默认验收通过', direction: 'custom' });
});

test('approveConfirmPlan forks release confirmation vs approve-only flow', () => {
  const withRelease = approveConfirmPlan(true, { repository: 'team/bridge', branch: 'main' });
  assert.equal(withRelease.needsConfirm, true);
  assert.equal(withRelease.okLabel, '验收并通过/发布');
  assert.equal(withRelease.alternateLabel, '仅验收不发布');
  assert.equal(withRelease.meta, 'team/bridge · main');
  assert.deepEqual(withRelease.primaryPayload, { decision: 'approve', auto_release: true });
  assert.deepEqual(withRelease.alternatePayload, { decision: 'approve', auto_release: false });

  const withoutRelease = approveConfirmPlan(false);
  assert.equal(withoutRelease.needsConfirm, false);
  assert.equal(withoutRelease.okLabel, '仅验收不发布');
  assert.equal(withoutRelease.alternateLabel, null);
  assert.deepEqual(withoutRelease.primaryPayload, { decision: 'approve', auto_release: false });
  assert.equal(withoutRelease.alternatePayload, null);
});

test('confirmModalStep locks Escape, cancel, close, and double-submit while running', () => {
  let state = confirmModalState();
  assert.equal(canDismissConfirmModal(state), true);

  const opened = confirmModalStep(state, { type: 'open' });
  state = opened.state;
  assert.equal(state.open, true);
  assert.equal(opened.controlsLocked, false);

  const started = confirmModalStep(state, { type: 'start', action: 'primary' });
  state = started.state;
  assert.equal(state.running, true);
  assert.equal(started.controlsLocked, true);
  assert.equal(canDismissConfirmModal(state), false);

  for (const dismiss of [{ type: 'escape' as const }, { type: 'cancel' as const }, { type: 'close' as const }]) {
    const blocked = confirmModalStep(state, dismiss);
    assert.equal(blocked.blocked, true);
    assert.equal(blocked.preventDefault, true);
    assert.equal(blocked.controlsLocked, true);
    assert.equal(blocked.state.open, true);
    assert.equal(blocked.state.running, true);
  }

  const doubleSubmit = confirmModalStep(state, { type: 'start', action: 'alternate' });
  assert.equal(doubleSubmit.blocked, true);
  assert.equal(doubleSubmit.state.activeAction, 'primary');
});

test('confirmModalStep unlocks on failure and resets cleanly on success or idle cancel', () => {
  const opened = confirmModalStep(confirmModalState(), { type: 'open' }).state;
  const running = confirmModalStep(opened, { type: 'start', action: 'alternate' }).state;

  const failed = confirmModalStep(running, { type: 'fail', error: '网络超时' });
  assert.equal(failed.state.open, true);
  assert.equal(failed.state.running, false);
  assert.equal(failed.state.error, '网络超时');
  assert.equal(failed.controlsLocked, false);
  assert.equal(canDismissConfirmModal(failed.state), true);

  // After failure unlocks the modal, Esc can dismiss it cleanly.
  const dismissed = confirmModalStep(failed.state, { type: 'escape' });
  assert.equal(dismissed.blocked, false);
  assert.equal(dismissed.preventDefault, false);
  assert.equal(dismissed.state.open, false);

  // Success closes modal and clears running state.
  const succeeded = confirmModalStep(running, { type: 'succeed' });
  assert.deepEqual(succeeded.state, { open: false, running: false, activeAction: null, error: '' });
  assert.equal(succeeded.controlsLocked, false);
});

test('同号卡按项目定位，讨论及未关联项目不能误用本机工程动作', async () => {
  const { default: cases } = await import('../scripts/work-cases.json', { with: { type: 'json' } });
  const [alpha, beta, self, delegated, help, chat, unbound] = cases;
  const board = [alpha, beta, delegated, unbound].map(item => ({
    project: item.project_id, work_id: item.work_id!, to_member: item.to_member, goal: item.goal,
    state: 'open' as const, progress: null, review: null,
  }));
  const sent = givenRows(board, [], NOW);
  assert.equal(new Set(sent.map(row => row.key)).size, 4);
  assert.deepEqual(sent.map(row => [row.project, row.workId, row.act]), [
    ['alpha', 'wk-20261212-1027-abcd', null], ['beta', 'wk-20261212-1027-abcd', null],
    ['alpha', 'wk-20261212-1029-a002', null], ['gamma', 'wk-20261212-1031-a004', null],
  ]);
  const review = card({ project: alpha.project_id, work_id: alpha.work_id!, kind: 'review',
    review: { head_sha: 'f'.repeat(40) } as CardView['review'] });
  const asked = [alpha, beta].map(item => ({ kind: 'review' as const, project: item.project_id,
    work_id: item.work_id!, worker: item.to_member, reviewer: null, goal: item.goal, tier: 'standard', head_sha: 'f'.repeat(40) }));
  assert.deepEqual(gates([review], [], NOW, [], [], asked).map(gate => gate.project), ['beta']);
  const asking = [alpha, beta].map(item => card({ project: item.project_id, work_id: item.work_id!,
    asks: [1, 2].map(id => ({ id, what: { kind: 'question', text: '第' + id + '题', options: [] }, at: NOW, reply: null })) }));
  const runs = [...asking, { ...asking[0], run_id: 'next-run' }, { ...asking[0], scope: 'fixture-b' }];
  assert.equal(new Set(rows(runs, 'doing', NOW).map(row => row.key)).size, 4);
  const questions = gates(runs, [], NOW);
  assert.equal(new Set(questions.map(row => row.key)).size, 8);
  assert.deepEqual(questions.map(item => item.local?.project), ['alpha', 'alpha', 'beta', 'beta', 'alpha', 'alpha', 'alpha', 'alpha']);
  const offers = [self, help, chat].filter(row => row.work_id).map(item => offer({ ...item, prompt: item.goal }));
  assert.deepEqual(gates([], offers, NOW).map(gate => gate.act), ['accept', 'workbench']);
  assert.equal(isKernelOffer({ ...offers[1], branch: 'handback/bob/' + help.work_id }), false);
});

test('待办、卡数和未读分别计算，重复事件不增项，代派已接不推断启动', () => {
  const one = card({ attention: 'unseen', asks: [1, 2].map(id => ({
    id, what: { kind: 'question', text: '第' + id + '题', options: [] }, at: NOW, reply: null,
  })) });
  const given: GivenCard = { project: 'beta', work_id: one.work_id, goal: '日期', state: 'doing', to_member: 'bob',
    progress: null, review: null };
  const input = gates([one], [], NOW);
  const queue = taskQueue([one], [...input, ...input], [given, given]);
  assert.deepEqual([queue.todo, queue.waiting, queue.unread], [2, 1, 1]);
  assert.deepEqual(queue.rows.map(row => [row.project, row.group]), [['alpha','待我答'], ['alpha','待我答'], ['beta','已接单']]);
  assert.match(sourceNotice([
    { project: 'alpha', checked_at: NOW, available: false, complete: false, reason: '超时' },
    { project: 'beta', checked_at: null, available: true, complete: false, reason: null },
  ]), /部分结果.*alpha.*旧结果，只读.*超时.*beta.*范围不全/);
  const old = { project: 'alpha', work_id: one.work_id, from_member: 'alice', to_member: 'bob', goal: '核对日期',
    stage: 'verify', head_sha: 'a'.repeat(40), merged: true };
  assert.match(taskDescription(old), /工程任务待核对$/);
  assert.match(taskDescription({ ...old, task: false }), /没有工程任务$/);
  assert.match(taskDescription({ ...old, task: true }), /已合并.*a{40}$/);
});
