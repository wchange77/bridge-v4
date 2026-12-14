import type { GoalInput } from './home-compose.ts';
import { invoke } from './native.ts';

export interface TemplateOrigin { project: string; scope: string }
export interface TemplateCheck { id: string; marker: string }
interface Skill { id: string; version: string; sha256: string }
interface Decision { id: string; work_id: string; at: number; sha256: string }
export interface Catalog extends TemplateOrigin {
  checks: TemplateCheck[];
  skills: Skill[] | null;
  decisions: Decision[] | null;
}

export const templateKinds = {
  fix: { name: '修复', example: '【填写要修复的问题】', hint: '先复现问题，修复后补回归测试。' },
  feature: { name: '功能', example: '【填写要实现的功能】', hint: '先确认范围，实现后验证主要用法和边界。' },
  verify: { name: '验证', example: '【填写要核对的结果】', hint: '仅核对结果，记录验证步骤和未通过项。' },
};
export type TemplateKind = keyof typeof templateKinds;
export interface TemplateDraft extends TemplateOrigin {
  kind: TemplateKind;
  version: number;
  check: TemplateCheck;
  skill?: Skill;
  decision?: Decision;
}

// CardCheck 只接收这三个嵌套目录标识。自动识别同样需要原生端核实当前项目的清单。
const nested = [
  { id: 'rust_workspace', marker: 'rust/Cargo.toml', name: 'Rust' },
  { id: 'desktop_npm', marker: 'desktop/package.json', name: 'npm' },
  { id: 'python_tests', marker: 'tests/', name: 'Python' },
];
const rootMarkers = new Set(['Cargo.toml', 'package.json', 'pyproject.toml', 'setup.py']);
export const checks = [
  ['', '验收 · 自动识别'],
  ...nested.map(row => [row.id, row.name + ' · ' + row.marker]),
];

function allowed(check: TemplateCheck) {
  return check && Object.keys(check).length === 2 &&
    (check.id === '' ? rootMarkers.has(check.marker) : nested.some(row => row.id === check.id && row.marker === check.marker));
}
const digest = (value: string) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const slug = (value: string) => typeof value === 'string' && /^[a-z0-9_-][a-z0-9._-]{0,79}$/i.test(value)
  && !value.includes('..') && !/^(?:bvl_|bm_|brf_|gh[pousr]_|github_pat_|glpat-|sk[-_]|eyJ)/i.test(value);
const workId = /^wk-\d{4}(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])-(?:[01]\d|2[0-3])[0-5]\d-[a-f0-9]{4}$/;
const changed = '项目或身份已变更，请重新选择模板。';
export function sameOrigin(a: TemplateOrigin, b?: TemplateOrigin | null) {
  return Boolean(a?.project && a.scope && b?.project === a.project && b.scope === a.scope);
}

// 只投影可用的公开标识。知识正文、账号、终端输出和本机路径都不进模板。
export function catalogFor(origin: TemplateOrigin, raw: Catalog): Catalog {
  if (!sameOrigin(origin, raw)) throw Error(changed);
  const checks = Array.isArray(raw.checks) ? raw.checks.filter(allowed).map(({ id, marker }) => ({ id, marker })) : [];
  const skills = Array.isArray(raw.skills) ? raw.skills
    .filter(row => slug(row?.id) && slug(row.version) && digest(row.sha256))
    .map(({ id, version, sha256 }) => ({ id, version, sha256 })) : null;
  const decisions = Array.isArray(raw.decisions) ? raw.decisions
    .filter(row => slug(row?.id) && workId.test(row.work_id) && digest(row.sha256) &&
      Number.isSafeInteger(row.at) && row.at > 0 && Number.isFinite(new Date(row.at * 1000).getTime()))
    .map(({ id, work_id, at, sha256 }) => ({ id, work_id, at, sha256 })) : null;
  return { project: origin.project, scope: origin.scope, checks, skills, decisions };
}

export async function templateCatalog(origin: TemplateOrigin): Promise<Catalog> {
  const { scope, project } = origin;
  const raw = await invoke<Catalog>('vessel_template_catalog', { project, scope })
    .catch(() => { throw Error('暂时无法核对项目目录和知识授权，请刷新模板后修订。'); });
  return catalogFor(origin, raw);
}

export function checkedTemplate(catalog: Catalog, draft: TemplateDraft): TemplateDraft {
  if (!sameOrigin(catalog, draft)) throw Error(changed);
  if (!Object.hasOwn(templateKinds, draft.kind) || draft.version !== 1) throw Error('模板版本已变化，请修订。');
  const { check, skill, decision } = draft;
  const targets = catalog.checks.filter(row => row.id === check?.id);
  if (!allowed(check) || targets.length !== 1 || targets[0].marker !== check.marker) {
    throw Error('当前验收方式或项目目录不符，请修订模板。');
  }
  const skills = catalog.skills?.filter(row => row.id === skill?.id && row.version === skill?.version) ?? [];
  if (skill && (skills.length !== 1 || skills[0].sha256 !== skill.sha256)) {
    throw Error('Skill 已变更或不再授权，请修订模板。');
  }
  const decisions = catalog.decisions?.filter(row => row.id === decision?.id && row.work_id === decision?.work_id) ?? [];
  if (decision && (decisions.length !== 1 || decisions[0].at !== decision.at || decisions[0].sha256 !== decision.sha256)) {
    throw Error('共享决定已变更或不再授权，请修订模板。');
  }
  return { project: catalog.project, scope: catalog.scope, kind: draft.kind, version: 1, check: targets[0],
    skill: skills[0], decision: decisions[0] };
}

export function applyText(kind: TemplateKind, text: string) {
  const { example, hint } = templateKinds[kind];
  return (text.trim() ? text : example) + ' ' + hint;
}

export function detachedText(kind: TemplateKind, text: string) {
  const suffix = ' ' + templateKinds[kind].hint;
  if (text === applyText(kind, '')) return '';
  return text.endsWith(suffix) ? text.slice(0, -suffix.length) : text;
}

export function references({ skill, decision }: TemplateDraft) {
  return (skill ? ' 参考 skills/' + skill.id + '@' + skill.version : '')
    + (decision ? ' 共享决定 ' + decision.work_id + ' ' + decision.id : '');
}

// 原卡找回只用请求号。只有用户明确从模板出卡时才核对这份快照，绝不把目录、正文或会话权限下发给执行器。
export async function recheckTemplate(origin: TemplateOrigin, input: GoalInput, current: () => boolean,
  load: (owner: TemplateOrigin) => Promise<Catalog> = templateCatalog) {
  if (!current()) return false;
  if (!input.template) return true;
  if (!sameOrigin(origin, input.template)) throw Error(changed);
  const catalog = await load(origin);
  if (!current()) return false;
  if (!sameOrigin(origin, catalog)) throw Error(changed);
  const draft = checkedTemplate(catalog, input.template);
  if ((input.check ?? '') !== draft.check.id || !input.goal.endsWith(references(draft)) ||
      input.goal.includes(templateKinds[draft.kind].example)) {
    throw Error('验收方式、引用或目标仍需修订，请重新核对模板。');
  }
  return true;
}
