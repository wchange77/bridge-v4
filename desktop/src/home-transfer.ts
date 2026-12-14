import { invoke } from './native.ts';
import { knob, message, node } from './home-dom.ts';
import { labels, moves, needsStop, type Execution, type Move } from './home-transfer-logic.ts';


export type Target = { scope: string; work_id: string; project: string };
export function setupTransfer(current: (id: Target) => boolean, refresh: () => Promise<void>) {
  const dialog = node('dialog', 'home-transfer');
  document.body.append(dialog);
  let active: Target | null = null;
  let ticket = 0;
  const clear = () => { ticket++; active = null; dialog.replaceChildren(); if (dialog.open) dialog.close(); };
  dialog.oncancel = clear;

  function open(id: Target) {
    if (!current(id)) return;
    active = id;
    const heading = node('h3', '', '换机继续');
    const title = node('p', '', id.project + ' / ' + id.work_id);
    const body = node('div');
    const result = node('p');
    result.setAttribute('role','status');
    dialog.setAttribute('aria-label','换机继续');
    const reload = knob('核对执行权', 'home-button', () => void call());
    const close = knob('关闭', 'home-button', clear);
    const tools = node('div', 'transfer-actions');
    tools.append(reload, close);
    dialog.replaceChildren(heading, title, body, result, tools);
    if (!dialog.open) dialog.showModal();

    function draw(snapshot: Execution) {
      const { state: s, local_sha } = snapshot;
      const phase = { active: '执行中', prepared: '等待原机停写', released: '原机已停写，等待接手', failed: '子任务失败，等待重试' }[s.phase];
      const add = (text: string) => body.append(node('p', '', text));
      add('本机 ' + s.device + ' · 原执行设备 ' + s.owner_device + ' · 第 ' + s.round + ' 轮');
      add(phase + (s.target_device ? ' → ' + s.target_device : ''));
      add('舰艇提交 ' + s.head_sha);
      if (local_sha && local_sha !== s.head_sha) add('本机提交 ' + local_sha);
      if (s.phase === 'prepared' && s.owner_device === s.device && (local_sha !== s.head_sha || s.head_sha !== s.target_sha))
        add('两边版本不一致，请撤回申请。原机推送当前提交后，由新机重新申请。');
      if (snapshot.paused && s.phase === 'active') add('本机仍处于停写状态。请核对执行设备和原工作树。');
      if (s.phase === 'active' && s.owner_device === s.device && s.can_write && !snapshot.paused)
        add('关闭原卡的 Orca 会话。确认改动均已提交、两边版本相同后，在新机器上打开本卡申请接手。');
      if (s.phase === 'active' && s.owner_device !== s.device)
        add('先拉取指定提交，再等待原机确认停写。接手时只启动新一轮，旧许可不会转移。');
      const allowed = moves(snapshot);
      if (allowed.includes('fail')) add('报失败会保留本机工作树。重试从舰艇提交开始，不会推送本机改动。');
      const check = node('input');
      check.type = 'checkbox';
      if (allowed.some(needsStop)) {
        const line = node('label');
        line.append(check, ' 我已停止原卡会话，核对过提交和接手机器');
        body.append(line);
      }
      const buttons = node('div', 'transfer-actions');
      const confirmations: HTMLButtonElement[] = [];
      for (const action of allowed) {
        const button = knob(labels[action], 'home-button', () => void call(action, snapshot, check.checked));
        if (needsStop(action)) { button.disabled = true; confirmations.push(button); }
        buttons.append(button);
      }
      check.onchange = () => confirmations.forEach(b => b.disabled = !check.checked);
      body.append(buttons);
    }

    async function call(action: Move | 'status' = 'status', seen?: Execution, stopped = false) {
      if (!current(id) || active !== id) return clear();
      const epoch = ++ticket;
      const valid = () => ticket === epoch && active === id && current(id);
      reload.disabled = true;
      body.replaceChildren();
      result.textContent = action === 'status' ? '正在核对执行权…' : '正在' + labels[action] + '…';
      try {
        if (action !== 'status') {
          await invoke('card_execution', { ...id, query: { action, seen, stopped } });
          await refresh();
          if (!valid()) return;
        }
        const snapshot = await invoke<Execution>('card_execution', { ...id, query: { action: 'status' } });
        if (!valid()) return;
        if (snapshot.state.project_id !== id.project || snapshot.state.work_id !== id.work_id)
          throw Error('交接状态与原任务不一致');
        result.textContent = action === 'status' ? '' : '已核对本次操作后的执行权。';
        draw(snapshot);
      } catch (error) {
        if (valid()) result.textContent = message(error) + (action === 'status' ? '' : '。请先核对执行权，再继续。');
        if (action !== 'status') await refresh();
      } finally { if (valid()) reload.disabled = false; }
    }
    void call();
  }
  return { open, clear, sync() { if (active && !current(active)) clear(); } };
}
