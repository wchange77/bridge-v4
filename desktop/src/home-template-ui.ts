import { knob, node } from './home-dom.ts';
import {
  applyText, checkedTemplate, checks, detachedText, references, sameOrigin, templateCatalog, templateKinds,
  type Catalog, type TemplateDraft, type TemplateKind, type TemplateOrigin,
} from './home-template.ts';

function suiteLabel(check: TemplateDraft['check']) {
  const label = check.id ? checks.find(([id]) => id === check.id)?.[1] : '';
  return label || '自动识别 · ' + check.marker;
}
function labelFor(owner: TemplateOrigin, draft: TemplateDraft) {
  const at = draft.decision ? ' · ' + new Date(draft.decision.at * 1000).toLocaleString() : '';
  return owner.project + ' · 舰桥内置' + templateKinds[draft.kind].name + ' v' + draft.version
    + ' · 验收 ' + suiteLabel(draft.check) + '。' + references(draft) + at;
}

function picker(label: string, options: string[], empty: string) {
  const field = node('select', 'home-input home-select');
  field.setAttribute('aria-label', label);
  field.style.minWidth = '0';
  field.style.maxWidth = '100%';
  for (const title of [empty, ...options]) field.append(node('option', '', title));
  field.disabled = !options.length;
  return field;
}

export function templatePicker(form: HTMLFormElement, goal: HTMLInputElement, owner: () => TemplateOrigin | null,
  composing: () => boolean) {
  const open = knob('项目模板', 'home-link', () => {
    if (goal.disabled || composing()) return;
    if (expanded) close();
    else void choose();
  });
  const note = node('div', 'home-form-note');
  note.setAttribute('role', 'status');
  const controls = node('div', 'home-drawer-acts');
  const editor = node('div', 'home-form-part');
  const block = node('div', 'home-form-part home-template');
  block.hidden = true;
  block.append(note, controls, editor);
  form.append(open);
  // 选择控件放在出卡表单之外，选项回车不会触发表单提交。

  let active: TemplateDraft | undefined;
  let verified = false;
  let expanded = false;
  let context: TemplateOrigin | null = null;
  let ticket = 0;
  let watch: AbortController | undefined;
  let timer: number | undefined;
  const changed = () => goal.dispatchEvent(new Event('input', { bubbles: true }));
  const current = (id: number, origin: TemplateOrigin) => ticket === id && sameOrigin(origin, owner()) && form.isConnected;

  function close(warning = '') {
    ticket++;
    watch?.abort();
    if (timer !== undefined) window.clearTimeout(timer);
    context = null;
    expanded = false;
    open.setAttribute('aria-expanded', 'false');
    open.textContent = active ? '修订模板' : '项目模板';
    note.textContent = warning;
    controls.replaceChildren();
    editor.replaceChildren();
    editor.hidden = true;
    block.hidden = !warning && !active;
    if (!active) return;
    const origin = owner();
    if (!warning && verified && origin && sameOrigin(active, origin)) {
      note.textContent = labelFor(origin, active) + ' 仅填入草稿，不授予执行权限。';
      monitor(origin);
    } else {
      verified = false;
      if (!warning) note.textContent = '模板引用待核对，请先修订或撤下模板。';
    }
    controls.append(knob('撤下模板', 'home-link', () => {
      if (!active || goal.disabled || composing()) return;
      goal.value = detachedText(active.kind, goal.value);
      active = undefined;
      close();
      changed();
      goal.focus();
    }));
  }

  function expired(reason: string) {
    const notify = !!active;
    verified = false;
    if (active) active = { ...active, skill: undefined, decision: undefined };
    close(reason);
    if (notify) changed();
  }

  // 不缓存知识正文。只在展示目录或使用模板期间复核，离开页面后清空可见的知识引用。
  function monitor(origin: TemplateOrigin, displayed?: Catalog) {
    context = origin;
    watch = new AbortController();
    document.addEventListener('visibilitychange', () => {
      if (document.hidden) expired('重新核对后可继续使用模板。');
    }, { signal: watch.signal });
    const id = ticket;
    async function refresh() {
      if (!form.isConnected) return;
      if (!sameOrigin(origin, owner()) || !form.getClientRects().length) {
        if (ticket === id) expired('重新核对后可继续使用模板。');
        return;
      }
      try {
        const live = await templateCatalog(origin);
        if (!current(id, origin)) return;
        if (active && verified) checkedTemplate(live, active);
        if (displayed && JSON.stringify(live) !== JSON.stringify(displayed)) {
          expired('模板来源有变化，请重新核对。');
          return;
        }
        timer = window.setTimeout(refresh, 30000);
      } catch {
        if (ticket === id) expired('目录或知识授权待核对，请修订模板。');
      }
    }
    timer = window.setTimeout(refresh, 30000);
  }

  async function choose() {
    const origin = owner();
    if (!origin) return;
    const prior = active;
    verified = false;
    close('正在核对本项目的验收目录和知识授权…');
    if (prior) changed();
    expanded = true;
    context = origin;
    open.textContent = '收起模板';
    open.setAttribute('aria-expanded', 'true');
    const id = ticket;
    try {
      const catalog = await templateCatalog(origin);
      if (!current(id, origin)) return;
      const { checks: allowed, skills, decisions } = catalog;
      const kinds = Object.keys(templateKinds) as TemplateKind[];
      const kind = picker('模板类型', kinds.map(key => templateKinds[key].name), '选择模板');
      const suite = picker('模板验收方式', allowed.map(suiteLabel), '选择验收方式');
      const skill = picker('引用项目 Skill', skills?.map(row => row.id + '@' + row.version) ?? [],
        skills === null ? 'Skill 授权待核对' : '不引用 Skill');
      const decision = picker('引用共享决定', decisions?.map(row =>
        row.work_id + ' · ' + row.id + ' · ' + new Date(row.at * 1000).toLocaleString()) ?? [],
        decisions === null ? '决定授权待核对' : '不引用决定');
      if (prior && sameOrigin(origin, prior)) {
        kind.selectedIndex = 1 + kinds.indexOf(prior.kind);
        suite.selectedIndex = 1 + allowed.findIndex(row => row.id === prior.check.id && row.marker === prior.check.marker);
        if (skills) skill.selectedIndex = 1 + skills.findIndex(row => row.id === prior.skill?.id &&
          row.version === prior.skill.version && row.sha256 === prior.skill.sha256);
        if (decisions) decision.selectedIndex = 1 + decisions.findIndex(row => row.id === prior.decision?.id &&
          row.work_id === prior.decision.work_id && row.at === prior.decision.at && row.sha256 === prior.decision.sha256);
      }
      const preview = node('p', 'home-form-note');
      preview.setAttribute('role', 'status');
      const actions = node('div', 'home-drawer-acts');
      const selection = (): TemplateDraft => ({
        ...origin, kind: kinds[kind.selectedIndex - 1], version: 1, check: allowed[suite.selectedIndex - 1],
        skill: skills?.[skill.selectedIndex - 1], decision: decisions?.[decision.selectedIndex - 1],
      });
      const apply = knob('填入草稿', 'home-button small', async () => {
        if (!current(id, origin) || goal.disabled || composing() || apply.disabled) return;
        const value = selection();
        apply.disabled = true;
        for (const field of [kind, suite, skill, decision]) field.disabled = true;
        try {
          const live = await templateCatalog(origin);
          if (!current(id, origin)) return;
          if (goal.disabled || composing()) return expired('请完成当前输入，再选择模板。');
          const draft = checkedTemplate(live, value);
          const text = active ? detachedText(active.kind, goal.value) : goal.value;
          goal.value = applyText(draft.kind, text);
          active = draft;
          verified = true;
          close();
          changed();
          goal.focus();
          if (!text.trim()) goal.setSelectionRange(0, templateKinds[draft.kind].example.length);
        } catch {
          if (ticket === id) expired('验收目录或知识引用已失效，请重新修订模板。');
        }
      });
      function describe() {
        const draft = selection();
        apply.disabled = !draft.kind || !draft.check;
        preview.textContent = draft.kind ? templateKinds[draft.kind].hint + references(draft) : '';
      }
      for (const field of [kind, suite, skill, decision]) field.onchange = describe;
      actions.append(kind, suite, skill, decision, apply);
      note.textContent = origin.project + ' · 舰桥内置 v1。只补充当前目标和验收方式，不带账号、密钥、终端记录或执行权限。';
      if (!allowed.length) note.textContent += ' 本机尚未核实可用验收目录，请先关联项目。仍可手动出卡。';
      editor.replaceChildren(actions, preview);
      editor.hidden = false;
      describe();
      monitor(origin, catalog);
    } catch {
      if (ticket === id) expired('无法核对本项目的模板来源，可手动填写目标。');
    }
  }

  function read() {
    const origin = owner();
    open.disabled = !origin;
    if (context && !sameOrigin(context, origin)) {
      verified = false;
      close();
    }
    const error = !active ? '' : !verified || !sameOrigin(active, origin) ? '请核对模板来源和验收目录，或撤下模板。'
      : goal.value.includes(templateKinds[active.kind].example) ? '请把模板中的提示替换为具体目标。' : '';
    return { selection: active, error, suffix: active && verified ? references(active) : '' };
  }
  return {
    block, read,
    restore(value?: TemplateDraft) {
      active = value;
      verified = false;
      close();
    },
    invalidate(draft: TemplateDraft) {
      if (active === draft) expired('验收目录或知识引用已失效，请重新修订模板。');
    },
  };
}
