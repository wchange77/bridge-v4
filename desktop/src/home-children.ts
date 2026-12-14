import { guardComposition } from './home-compose.ts';
import { knob, message, node } from './home-dom.ts';
import { runArgs, runKey, type CardView } from './home-logic.ts';
import { childInput, childReason, matchesTeam, pendingChild, releaseChild, submitChild, type Team } from './home-children-logic.ts';
import { invoke } from './native.ts';

export function setupChildren(after: HTMLElement, start: (card: CardView, work: string) => void, handover: (card: CardView) => void) {
  const panel = node('details','home-inspection');
  const info = node('p','home-form-note');
  info.setAttribute('role','status');
  const content = node('div','home-form-part');
  const refresh = knob('核对子任务','home-link',() => void load());
  panel.append(node('summary','','同级子任务与交回结果'),info,refresh,content);
  panel.hidden = true;
  after.after(panel);
  let active: CardView | null = null;
  let ticket = 0;
  let signature = '';
  const reset = () => { ++ticket; info.textContent = ''; refresh.disabled = false; content.replaceChildren(); };
  function show(card: CardView, disabled: boolean) {
    if (disabled || !card.scope || !card.run_id || card.kind === 'review') return close();
    const next = JSON.stringify([runKey(card),card.round,card.launched,card.paused,card.phase]);
    if (signature === next) return;
    if (active && runKey(active) !== runKey(card)) close();
    signature = next;
    active = card;
    panel.hidden = false;
    reset();
    if (panel.open) void load();
  }
  function close() {
    reset();
    panel.hidden = true;
    panel.open = false;
    active = null;
    signature = '';
  }
  panel.ontoggle = () => { if (panel.open) void load(); else reset(); };

  async function load(feedback = '') {
    if (!active || !panel.open) return;
    reset();
    const id = ticket;
    const card = active;
    const current = () => active === card && id === ticket && panel.open;
    info.textContent = '正在核对主卡和子任务…';
    refresh.disabled = true;
    try {
      const data = await invoke<Team>('card_children',{...runArgs(card),query:{action:'status'}});
      if (!current()) return;
      if (!matchesTeam(card,data)) throw Error('执行轮次已变化。');
      const parent = data.parent;
      if (parent) {
        info.textContent = '主卡 ' + parent.work_id + ' · ' + (parent.required ? '必需' : '选做') +
          ' · 允许改动 ' + parent.paths.join('、') + (parent.depends_on.length ? ' · 依赖 ' + parent.depends_on.join('、') : '');
        if (!['returned','merged'].includes(card.phase)) content.append(knob('换机、报告失败或重试','home-button',() => handover(card)));
        return;
      }
      const pending = data.children.filter(c => c.required && (c.phase !== 'returned' || !c.head_sha));
      const activeCount = data.children.filter(c => c.phase === 'running').length;
      info.textContent = [feedback, '子任务执行中 ' + activeCount + '/2', data.children.length === 0 ? '还没有子任务'
        : pending.length ? '仍需 ' + pending.length + ' 项交回，主卡暂不能交回' : '必需项已交回，请核对结果并整合后复测',
        data.blocked].filter(Boolean).join(' · ');
      for (const child of data.children) {
        const row = node('article','home-form-note');
        const state = childReason(child,data);
        row.append(node('strong','',child.work_id + ' · ' + child.to_member + ' · ' + state),
          node('p','',(child.required ? '必需' : '选做') + ' · ' + child.paths.join('、')));
        if (child.depends_on.length) row.append(node('p','','依赖 ' + child.depends_on.join('、')));
        if (child.head_sha) row.append(node('code','',child.head_sha));
        if (child.to_member === data.member && state === '可以开工' && data.round)
          row.append(knob('在本机启动该子任务','home-button',() => { if (current()) start(card,child.work_id); }));
        content.append(row);
      }

      let busy = false;
      async function submit(spec: ReturnType<typeof childInput> | null) {
        if (busy || !current()) return;
        busy = true;
        refresh.disabled = true;
        info.textContent = spec ? '正在出子任务…' : '正在核对原请求…';
        try {
          const receipt = await submitChild(card,spec,current);
          if (!current()) return;
          if (receipt) await load('已核实子任务 ' + receipt.work_id + ' · ' + receipt.to_member);
          else if (receipt === null) {
            info.textContent = '原请求暂未查到。可按原样重试，或确认放弃原请求号后另出。';
            const saved = pendingChild(card);
            if (saved && !content.querySelector('[data-key="child-clear"]')) content.prepend(
              knob('放弃原请求号','home-link',() => {
                if (!current() || busy) return;
                releaseChild(card,saved);
                void load();
              },'child-clear'));
          }
        } catch (error) {
          if (current()) info.textContent = message(error) + ' 可用原请求号核对，重试不会重复出卡。';
        } finally {
          if (current()) { busy = false; refresh.disabled = false; recover.hidden = !pendingChild(card); }
        }
      }
      const recover = knob('查原子任务回执','home-button',() => void submit(null));
      recover.hidden = !pendingChild(card);
      content.append(recover);
      if (!data.round || !data.head_sha || !data.recipients.length) return;
      const form = node('form','home-form-part');
      const composing = guardComposition(form);
      const add = (text: string, input: HTMLElement) => {
        const label = node('label','home-field',text);
        label.append(input);
        form.append(label);
      };
      form.append(node('p','home-form-note','主卡第 ' + data.round + ' 轮 · 舰艇提交 ' + data.head_sha.slice(0,12) +
        '。子卡独立开工，沿用 ' + card.criteria.join(' ') + '。主卡保留一条执行线。'));
      const recipient = node('select','home-input');
      for (const member of data.recipients) {
        const option = node('option','',member === data.member ? member + '（自己）' : member);
        option.value = member;
        recipient.append(option);
      }
      recipient.value = data.recipients.includes(data.member) ? data.member : data.recipients[0];
      add('接卡成员 · Codex', recipient);
      const goal = node('input','home-input');
      add('子任务目标',goal);
      const files = node('textarea','home-input');
      files.rows = 2;
      add('允许改动的相对路径，每行一项',files);
      const dependencies = data.children.map(child => {
        const check = node('input');
        check.type = 'checkbox';
        add('等待 ' + child.work_id + ' 交回',check);
        return { id:child.work_id,check };
      });
      const required = node('input');
      required.type = 'checkbox';
      required.checked = true;
      add('必须交回才能完成主卡',required);
      const send = node('button','home-button','派出同级子任务');
      send.type = 'submit';
      form.append(send);
      form.onsubmit = event => {
        event.preventDefault();
        if (composing() || busy || !current()) return;
        try {
          const spec = childInput(data,goal.value,recipient.value,files.value,
            dependencies.filter(x => x.check.checked).map(x => x.id),required.checked);
          void submit(spec);
        } catch (error) { info.textContent = message(error); }
      };
      content.append(form);
    } catch (error) {
      if (current()) { info.textContent = message(error); content.replaceChildren(); }
    } finally { if (current()) refresh.disabled = false; }
  }
  return { show, close, clear:close };
}
