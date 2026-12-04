import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  ACT_LABEL, CARD_AGENT, agentName, ago, alertGate, badge, bulkPlan, bytes, cardState, cleanLine, cleanPlan, clock, deviceName, exhausted, gates,
  headline, healthLine, healthRows, hostOf, isDone, isKernelOffer, orcaState, phaseLabel, phaseTone, quotaText, rows, setupView, sheet, stats,
  sweepView, vesselLine,
  type CardView, type CleanPreview, type DeviceAlert, type Offer, type SetupItem,
} from './home-logic.ts';
import type { HealthView } from './panel-logic.ts';

const NOW = 1_800_000_000;

function card(overrides: Partial<CardView> = {}): CardView {
  return {
    project: 'alpha', work_id: 'wk-20261204-1000-aaaa', goal: '改登录页的报错文案', prompt: null,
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

  assert.equal(quotaText([], morning), '智能体没说用完');
  assert.equal(quotaText([resumed], morning), '智能体没说用完');
  assert.equal(quotaText(all, morning),
    'Claude 用完，它没说几点恢复；1 张卡等你点「让它接着改」。Codex 用完，14:20 恢复；1 张卡到点自动接着做，1 张卡等你点「让它接着改」');
  assert.equal(quotaText([handed], until + 60), 'Codex 恢复了；1 张卡等你点「让它接着改」');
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

test('handing back shows where it is, and what was last said to the agent', () => {
  const returning = sheet(card({ phase: 'returning', step: 'test', checked: passed() }), NOW);
  assert.deepEqual(returning.steps.map((step) => step.state), ['done', 'done', 'now', 'todo', 'todo']);
  assert.equal(returning.checks[2].note, '在交回');
  const fresh = sheet(card({ phase: 'returning', step: null }), NOW);
  assert.equal(fresh.steps[0].state, 'now');

  const returned = sheet(card({ phase: 'returned', checked: passed() }), NOW);
  assert.deepEqual(returned.steps.map((step) => step.state), ['done', 'done', 'done', 'done', 'todo']);
  assert.equal(returned.checks[3].note, '等有合并权限的人');
  assert.deepEqual(returned.acts, [{ act: 'web', label: '在舰艇里看', primary: false }]);

  const merged = sheet(card({ phase: 'merged', checked: passed() }), NOW);
  assert.ok(merged.steps.every((step) => step.state === 'done'));
  assert.equal(merged.passed, '4 / 4');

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
  assert.equal(question.key, 'ask:busy:1');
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
  assert.deepEqual([warning.act, warning.label, warning.other, warning.rec, warning.bulk, warning.error], ['ack', '知道了', '看设备', true, false, false]);
  const host = alertGate(alert({ id: 'b'.repeat(32), device: '_vessel:host', hub: true, item: 'repos', level: 'critical', used_pct: 96 }), NOW);
  assert.deepEqual([host.title, host.error], ['舰艇主机的仓库盘用了 96%', true]);
  assert.match(host.line, /满了会写不进文件/);
  assert.equal(alertGate(alert({ kind: 'offline', item: 'connection', used_pct: null }), NOW).title, 'desk（alice）一刻钟没报到');
  assert.equal(alertGate(alert({ kind: 'service', item: 'sshd', level: 'critical', used_pct: null }), NOW).title, 'desk（alice）的服务 sshd 停了');
  assert.equal(alertGate(alert({ kind: 'device', item: 'health', used_pct: null }), NOW).title, 'desk（alice）报上来的状态不是在线');

  const waiting = card({ work_id: 'wk-20261204-0900-cccc', attention: 'you', advice: 'hand_back', risk: 'safe', phase: 'ready' });
  const list = gates([waiting], [offer()], NOW, [{ id: 'c1', targets: [{ path: '/tmp/x' }] }],
    [alert(), alert({ id: 'b'.repeat(32), level: 'critical', since: NOW - 600 })]);
  assert.deepEqual(list.map((gate) => gate.kind), ['card', 'alert', 'alert', 'offer', 'clean']);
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
