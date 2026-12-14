import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parseGoal } from './home-compose.ts';
import { lookupRequest, pendingRequest, sendRequest } from './home-request.ts';
import {
  applyText, catalogFor, checkedTemplate, detachedText, recheckTemplate, references, templateKinds,
  type Catalog, type TemplateDraft, type TemplateOrigin,
} from './home-template.ts';

const origin = { scope: 'device-user-a', project: 'alpha' };
const second = { ...origin, project: 'beta' };
const cargo = { id: 'rust_workspace', marker: 'rust/Cargo.toml' };
const npm = { id: 'desktop_npm', marker: 'desktop/package.json' };
const skill = { id: 'smoke-check', version: '1.2', sha256: 'a'.repeat(64) };
const decision = { id: 'answer-3', work_id: 'wk-20261213-0800-abcd', at: 1790000000, sha256: 'b'.repeat(64) };
const raw = { ...origin, checks: [cargo, npm], skills: [skill], decisions: [decision] };
const clean = () => catalogFor(origin, raw);
const selected = (patch: Partial<TemplateDraft> = {}): TemplateDraft => ({
  ...origin, kind: 'fix', version: 1, check: cargo, skill, decision, ...patch,
});
const input = (template: TemplateDraft) => ({
  template, goal: applyText(template.kind, '登录后刷新') + references(template), check: template.check.id || undefined,
  to_member: null,
});

test('修复、功能、验证都只生成可见文字，同一模板在不同项目按实际目录选择', () => {
  assert.deepEqual(Object.keys(templateKinds), ['fix', 'feature', 'verify']);
  const catalog = clean();
  const beta = catalogFor(second, { ...raw, ...second, checks: [npm] });
  for (const kind of ['fix', 'feature', 'verify'] as const) {
    const draft = checkedTemplate(catalog, selected({ kind }));
    const text = applyText(draft.kind, '核对日期');
    assert.ok(text.includes('核对日期') && text.includes(templateKinds[kind].hint));
    assert.equal(detachedText(kind, text), '核对日期');
    assert.equal(detachedText(kind, '自己的修订'), '自己的修订');
    assert.equal(detachedText(kind, applyText(kind, '')), '');
    assert.match(references(draft), /skills\/smoke-check@1\.2.*wk-20261213-0800-abcd.*answer-3/);
    assert.doesNotMatch(references(draft), /device-user|aaaaaaa|bbbbbbb/);
    assert.throws(() => checkedTemplate(beta, draft), /项目|身份/);
    const other = checkedTemplate(beta, selected({ ...second, kind, check: npm }));
    assert.equal(other.project, 'beta');
    assert.throws(() => checkedTemplate(catalog, other), /项目/);
  }
});

test('验收只收实际目录与固定标识，拒绝额外命令、目录错配、未知方式和版本', () => {
  for (const candidate of [
    { ...cargo, id: 'shell' }, { ...cargo, marker: '../rust/Cargo.toml' }, { ...cargo, marker: 'desktop/package.json' },
    { ...npm, command: ['npm','install'] }, { id: '', marker: '.' }, { id: 'python_tests', marker: 'tests' },
    { id: '', marker:'tests/' }, { id:'', marker:'pytest.ini' },
  ]) {
    const list = catalogFor(origin, { ...raw, checks: [candidate] });
    assert.deepEqual(list.checks, []);
    assert.throws(() => checkedTemplate(list, selected({ check: candidate })), /验收|目录/);
  }
  for (const check of [cargo, npm, { id: 'python_tests', marker: 'tests/' }, { id: '', marker: 'Cargo.toml' },
    { id: '', marker: 'package.json' }, { id: '', marker: 'pyproject.toml' },
    { id: '', marker: 'setup.py' }]) {
    const list = catalogFor(origin, { ...raw, checks: [check] });
    assert.deepEqual(checkedTemplate(list, selected({ check })).check, check);
  }
  assert.throws(() => checkedTemplate(clean(), selected({ version: 2 })), /版本/);
  assert.throws(() => checkedTemplate(clean(), selected({ kind: '__proto__' as 'fix' })), /模板/);
});

test('不复制技能正文、账号或路径，不显示损坏或有歧义的引用', () => {
  const catalog = catalogFor(origin, { ...raw, owner: 'alice',
    skills: [{ ...skill, markdown: 'do not expose' }, { ...skill, id: '../elsewhere' }, { ...skill, version: '@someone' },
      { ...skill, id: 'bvl_' + 'x'.repeat(32) }, { ...skill, sha256: '?' }],
    decisions: [{ ...decision, summary: 'do not expose' }, { ...decision, work_id: 'not-work' },
      { ...decision, id: '/fixture/invalid-id' }, { ...decision, at: -1 }],
  });
  assert.deepEqual(catalog, clean());
  assert.throws(() => catalogFor(origin, { ...raw, scope: 'another-user' }), /项目|身份/);
  assert.throws(() => catalogFor(second, raw), /项目/);
  assert.throws(() => checkedTemplate({ ...clean(), skills: [skill, skill] }, selected()), /技能|Skill/);
  assert.throws(() => checkedTemplate({ ...clean(), decisions: [decision, decision] }, selected()), /决定/);
});

test('出卡前只读回查，撤权、版本过期、目录被换或原文被篡改都需修订', async () => {
  const current = () => true;
  for (const change of [{ skills: null }, { decisions: null }, { skills: [{ ...skill, version: '2' }] },
    { skills: [{ ...skill, sha256: 'f'.repeat(64) }] }, { decisions: [{ ...decision, at: decision.at + 1 }] },
    { decisions: [{ ...decision, sha256: 'c'.repeat(64) }] }, { checks: [npm] }]) {
    await assert.rejects(recheckTemplate(origin, input(selected()), current, async () => ({ ...clean(), ...change })), /修订/);
  }
  for (const change of [{ check: 'unknown' }, { goal: '取消引用' }]) {
    await assert.rejects(recheckTemplate(origin, { ...input(selected()), ...change }, current, async () => clean()), /修订/);
  }
  const reads: TemplateOrigin[] = [];
  const load = async (owner: TemplateOrigin): Promise<Catalog> => {
    reads.push(owner);
    return { ...clean(), skills: null, decisions: null };
  };
  assert.ok(await recheckTemplate(origin, { goal: '普通目标', to_member: null }, current, load));
  assert.equal(reads.length, 0);
  const basic = selected({ skill: undefined, decision: undefined });
  assert.ok(await recheckTemplate(origin, input(basic), current, load));
  assert.deepEqual(reads, [origin]);
  assert.equal(await recheckTemplate(origin, input(basic), () => false, load), false);
  let active = true;
  assert.equal(await recheckTemplate(origin, input(basic), () => active, async () => { active = false; return clean(); }), false);
  await assert.rejects(recheckTemplate(second, input(selected()), current, load), /项目/);
  assert.equal(reads.length, 1);
});

test('模板附加的技能与决定计入正文，不能绕过原输入的字数限制', async () => {
  const draft = selected();
  const suffix = references(draft);
  const exact = '测'.repeat(160 - [...suffix].length) + suffix;
  const valid = parseGoal('@bob ' + exact, '', 'alice', draft.check.id);
  assert.equal(valid.error, '');
  assert.equal(valid.input.to_member, 'bob');
  assert.equal(valid.input.goal, exact);
  assert.match(parseGoal('测' + exact, '', 'alice', draft.check.id).error, /160/);
  const pending = { ...input(draft), goal: applyText('fix', '') + suffix };
  await assert.rejects(recheckTemplate(origin, pending, () => true, async () => clean()), /修订/);
});

test('模板确认只取登记标识，失去知识授权后也能按原请求查回卡片', async t => {
  const calls: string[] = [];
  const disk = new Map<string,string>();
  const localStorage = { getItem: (key: string) => disk.get(key) ?? null,
    setItem: (key: string, value: string) => disk.set(key, value), removeItem: (key: string) => disk.delete(key) };
  let revoked = false;
  const receipt = { project_id: origin.project, work_id: 'wk-20261212-1029-a002', to_member: 'bob', status: 'offered' };
  const invoke = async (command: string, args: Record<string,string>) => {
    calls.push(command);
    if (command === 'vessel_template_catalog') {
      assert.deepEqual(args, origin);
      return revoked ? { ...raw, skills: null } : raw;
    }
    if (command === 'card_give_lookup') {
      assert.equal(args.request_id, pendingRequest(origin)?.request_id);
      return receipt;
    }
    assert.equal(command, 'card_give');
    assert.deepEqual(Object.keys(args).sort(), ['check', 'goal', 'project', 'request_id', 'scope', 'to_member']);
    assert.equal(args.check, cargo.id);
    assert.match(args.goal, /smoke-check@1\.2/);
    assert.doesNotMatch(args.goal, /aaaaaaa|bbbbbbb|alice/);
    throw Error('未收到回执');
  };
  Object.assign(globalThis, { localStorage, window: { __TAURI_INTERNALS__: { invoke } } });
  t.after(() => { Reflect.deleteProperty(globalThis, 'window'); Reflect.deleteProperty(globalThis, 'localStorage'); });
  const active = () => true;
  const body = { ...input(selected()), to_member: 'bob' };
  assert.ok(await recheckTemplate(origin, body, active));
  assert.deepEqual(calls, ['vessel_template_catalog']);
  await assert.rejects(sendRequest(origin, body, active), /回执/);
  assert.doesNotMatch([...disk.values()].join(''), /smoke-check|bob|登录|rust_workspace/);
  revoked = true;
  await assert.rejects(recheckTemplate(origin, body, active), /修订/);
  assert.deepEqual(await lookupRequest(origin, pendingRequest(origin)!), receipt);
  assert.deepEqual(calls, ['vessel_template_catalog', 'card_give', 'vessel_template_catalog', 'card_give_lookup']);
});
