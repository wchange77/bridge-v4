import { node } from './home-dom.ts';
import { giveTo } from './home-logic.ts';
import { checks, recheckTemplate, sameOrigin, type TemplateDraft, type TemplateOrigin } from './home-template.ts';
import { templatePicker } from './home-template-ui.ts';
export { checks };

export interface GoalInput { goal: string; to_member: string | null; check?: string; template?: TemplateDraft }
export interface GoalDraft { text: string; recipient: string; check?: string; template?: TemplateDraft }

export function parseGoal(text: string, recipient: string, me?: string | null, check?: string) {
  const given = giveTo(text);
  const goal = given?.goal ?? text.trim();
  const target = recipient.trim().replace(/^@/, '') || given?.member || '';
  const input: GoalInput = { goal, to_member: target && target !== me ? target : null, check: check || undefined };
  const chars = [...goal].length;
  const bytes = new TextEncoder().encode(goal).length;
  const count = chars + '/160 字 · ' + bytes + '/640 字节';
  const error = (text.trimStart().startsWith('@') && !given) || (recipient.trim() && !/^@?[A-Za-z0-9][A-Za-z0-9_.-]{0,79}$/.test(recipient.trim()))
    ? '请核对收件人，或按「@成员 任务目标」填写。'
    : given && given.member !== target ? '收件人和目标开头的 @成员 不一致。'
    : check && !checks.some(([id]) => id === check) ? '请选择可用的验收方式。'
    : !goal ? '请填写任务目标。'
    : chars > 160 || bytes > 640 ? '正文最多 160 个字符、640 字节。'
    : '';
  return { input, error, count };
}

// 有些输入法先结束组词，再由同一次回车触发表单提交。
export function guardComposition(form: HTMLFormElement) {
  let active = false;
  let choosing = false;
  function hold() {
    choosing = true;
    setTimeout(() => { choosing = false; }, 0);
  }
  form.addEventListener('compositionstart', () => { active = true; });
  form.addEventListener('compositionend', () => { active = false; hold(); });
  form.addEventListener('keydown', event => {
    if (event.key === 'Enter' && (active || event.isComposing || event.keyCode === 229)) hold();
  });
  return () => active || choosing;
}

export function goalFields(form: HTMLFormElement, goal: HTMLInputElement, project = '', check?: HTMLSelectElement,
  owner?: () => TemplateOrigin | null) {
  const recipient = node('input', 'home-input home-recipient');
  recipient.placeholder = '收件人，留空给自己';
  recipient.setAttribute('aria-label', '收件人' + (project ? ' · ' + project : ''));
  recipient.autocomplete = 'off';
  const meter = node('span', 'home-sub home-goal-count');
  form.insertBefore(recipient, goal);
  const pending = node('div', 'home-drawer-acts');
  pending.setAttribute('role', 'status');
  pending.hidden = true;
  form.append(meter, pending);
  const composing = guardComposition(form);
  const picker = owner ? templatePicker(form, goal, owner, composing) : null;
  function draft(): GoalDraft {
    const template = picker?.read().selection;
    return { text: goal.value, recipient: recipient.value, check: check?.value, ...(template ? { template } : {}) };
  }
  function restore(saved?: GoalDraft) {
    const current = owner?.();
    if (saved?.template && (!picker || current && !sameOrigin(saved.template, current))) saved = undefined;
    picker?.restore(saved?.template);
    goal.value = saved?.text ?? '';
    recipient.value = saved?.recipient ?? '';
    if (check) check.value = saved?.check ?? '';
  }
  function read(me?: string | null) {
    const state = picker?.read();
    const template = state?.selection;
    if (check) {
      check.disabled = Boolean(template);
      if (template) check.value = template.check.id;
    }
    const text = goal.value.trim() ? goal.value.trimEnd() + (state?.suffix ?? '') : '';
    const parsed = parseGoal(text, recipient.value, me, template?.check.id ?? check?.value);
    if (template) {
      parsed.input.template = template;
      parsed.error = state?.error || parsed.error;
    }
    meter.textContent = parsed.count;
    meter.dataset.tone = parsed.error && goal.value ? 'orange' : 'muted';
    return parsed;
  }
  async function verify(origin: TemplateOrigin, input: GoalInput, current: () => boolean) {
    if (!input.template) return current();
    const active = () => {
      if (!current() || !sameOrigin(origin, owner?.())) return false;
      const state = picker?.read();
      return !state?.error && state?.selection === input.template;
    };
    try {
      return await recheckTemplate(origin, input, active);
    } catch (cause) {
      if (active()) picker?.invalidate(input.template);
      throw cause;
    }
  }
  return { recipient, composing, draft, restore, read, pending, templatePanel: picker?.block, recheckTemplate: verify };
}
