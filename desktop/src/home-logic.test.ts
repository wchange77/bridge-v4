import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  ACT_LABEL, agentName, ago, badge, bulkPlan, gates, headline, isDone, isKernelOffer, orcaState, phaseLabel,
  phaseTone, rows, setupView, sheet, stats, type CardView, type Offer, type SetupItem,
} from './home-logic.ts';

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
    card({ work_id: 'old', attention: 'you', phase: 'waiting', advice: 'open_orca', risk: 'safe', note: '额度用完，19:00 恢复', updated_at: NOW - 900 }),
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
  assert.equal(waiting.line, '额度用完，19:00 恢复');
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
  assert.equal(cleanups[0].label, '在工作台处理');
  assert.equal(cleanups[0].bulk, false);

  const plan = bulkPlan(list);
  assert.deepEqual(plan, { count: 2, skipped: 1, summary: '交回 1 件，让 1 件接着改' });
  assert.deepEqual(bulkPlan(list.filter((gate) => gate.act !== 'nudge')).summary, '交回 1 件');
  assert.deepEqual(bulkPlan([]), { count: 0, skipped: 0, summary: '' });

  const numbers = stats(cards, list);
  assert.deepEqual(numbers, { gates: 8, doing: 7, back: 1, broken: 1 });
  assert.equal(badge(list), '8');
  assert.equal(badge([]), '');
});

test('the headline says what is waiting and what is running', () => {
  const none = { gates: 0, doing: 0, back: 0, broken: 0 };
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
  assert.deepEqual(setupView([item('error', false)]), { rows: [{ label: '状态', text: 'error bad', state: 'bad' }], summary: '查不到 Orca 的状态', fixable: false });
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
  const done = setupView([...healthy, item('extra', true)]);
  assert.deepEqual([done.summary, done.fixable], ['都配好了', false]);
  assert.deepEqual(done.rows.map((row) => row.state), ['ok', 'ok', 'ok', 'ok', 'later', 'ok']);
  assert.equal(done.rows[0].label, '命令行');
  assert.equal(setupView([{ key: 'cli', ok: true, text: '命令行：/usr/bin/orca' }]).rows[0].text, '/usr/bin/orca');
  assert.equal(done.rows[5].label, 'extra');
});
