import { node } from './home-dom.ts';
import { isDone, runKey, type CardView, type Gate, type GivenCard } from './home-logic.ts';

export interface Source {
  project: string; checked_at: number | null; complete: boolean; available: boolean; reason: string | null;
}

export interface TaskLookup {
  project: string; work_id: string; goal: string; from_member: string; to_member: string; stage: string;
  task?: boolean | null; progress?: { text: string; at: number } | null; head_sha?: string | null; merged?: boolean | null;
}

export function taskDescription(item: TaskLookup) {
  const stage = item.task === false ? '只有讨论，没有工程任务' : item.task !== true ? '工程任务待核对'
    : item.merged ? '已合并' : item.stage === 'open' ? '待接单' : item.stage === 'doing' ? '已接单，启动情况待核对'
    : item.stage === 'verify' ? '待验收' : '进度待核对';
  return [item.project, item.work_id, item.goal, item.from_member + ' → ' + item.to_member, stage,
    item.progress?.text, item.task ? item.head_sha : null].filter(Boolean).join(' · ');
}

export function sourceNotice(sources: readonly Source[]) {
  const partial = sources.filter(item => !item.available || !item.complete);
  if (!partial.length) return '';
  return '仅显示部分结果。' + partial.map(item => {
    const when = item.checked_at ? new Date(item.checked_at * 1000).toLocaleString() : '未核实';
    const status = item.available ? '范围不全' : item.checked_at ? '旧结果，只读' : '暂不可用';
    return [item.project, status, when, item.reason].filter(Boolean).join(' · ');
  }).join('。');
}

const groups = ['待我答', '待我接', '等对方接', '待验收', '异常', '已接单', '执行中', '近期结果'] as const;
type Group = typeof groups[number];
export type QueueRow = {
  key: string; project: string; workId: string; group: Group; title: string; detail: string;
  gate: boolean; run?: string;
};

function category(gate: Gate): Group {
  if (gate.kind === 'ask' || gate.kind === 'propose') return '待我答';
  if (gate.kind === 'offer') return gate.act === 'start' ? '已接单' : '待我接';
  if (gate.error || gate.act === 'retry' || gate.act === 'nudge') return '异常';
  return gate.act === 'open_orca' ? '待我答' : '待验收';
}

/** 一张卡可含多个问题。未读单独统计，收到同一项的重复通知不加数。 */
export function taskQueue(cards: readonly CardView[], gates: readonly Gate[], given: readonly GivenCard[]) {
  const rows = new Map<string, QueueRow>();
  const listed = new Set<string>();
  const unread = new Set<string>();
  for (const gate of gates) {
    if (!gate.project || !gate.workId || gate.act === 'workbench' || !['card','offer','ask','propose','review','merge'].includes(gate.kind)) continue;
    const { key, project, workId, title } = gate;
    rows.set(key, { key, project, workId, title, group: category(gate), detail: gate.line,
      gate: true, run: gate.local && runKey(gate.local) });
    listed.add(project + '/' + workId);
  }
  const todo = rows.size;
  const waiting = listed.size;
  for (const card of cards) {
    const key = card.project + '/' + card.work_id;
    if (card.attention === 'unseen') unread.add(key);
    if (listed.has(key)) continue;
    const group = isDone(card) ? '近期结果' : card.phase === 'broken' || card.phase === 'failed' ? '异常'
      : card.phase === 'starting' ? '已接单' : '执行中';
    rows.set(key, { key: runKey(card), group, project: card.project, workId: card.work_id, title: card.goal,
      detail: card.note ?? '', gate: false, run: runKey(card) });
    listed.add(key);
  }
  for (const card of given) {
    const key = card.project + '/' + card.work_id;
    if (listed.has(key)) continue;
    const group = card.state === 'open' ? '等对方接' : card.state === 'merged' ? '近期结果'
      : card.state === 'merge' || card.state === 'review' ? '待验收' : card.state === 'doing' ? '已接单' : '执行中';
    rows.set(key, { key, group, project: card.project, workId: card.work_id, title: card.goal, gate: false,
      detail: '给 ' + card.to_member + (card.progress ? ' · ' + card.progress.text : '') });
  }
  const ordered = [...rows.values()].sort((a, b) => groups.indexOf(a.group) - groups.indexOf(b.group));
  return { rows: ordered, todo, waiting, unread: unread.size };
}

// 相同的行沿用原节点，焦点和正在读的位置都留在原处。签名只存在内存中。
const rendered = new WeakMap<HTMLElement, Map<string, { signature: string; element: HTMLElement }>>();
export function syncRows<T extends { key: string }>(box: HTMLElement, items: readonly T[],
  draw: (item: T) => HTMLElement, state?: (item: T) => unknown) {
  const previous = rendered.get(box);
  const next = new Map<string, { signature: string; element: HTMLElement }>();
  for (const item of items) {
    const signature = JSON.stringify([item, state?.(item)]);
    const old = previous?.get(item.key);
    next.set(item.key, old?.signature === signature ? old : { signature, element: draw(item) });
  }
  previous?.forEach(({ element }, key) => { if (next.get(key)?.element !== element) element.remove(); });
  let i = 0;
  for (const { element } of next.values()) {
    const before = box.children.item(i++);
    if (element !== before) box.insertBefore(element, before);
  }
  rendered.set(box, next);
}

export function setupQueue(before: HTMLElement) {
  const notice = node('p', 'home-hint');
  notice.dataset.tone = 'orange';
  notice.setAttribute('role', 'status');
  const details = node('details', 'home-task-queue');
  const summary = node('summary', 'home-hint');
  const list = node('ul', 'home-list');
  details.append(summary, list);
  before.before(notice, details);
  return (cards: readonly CardView[], gates: readonly Gate[], given: readonly GivenCard[], partial: string,
    stale: (project: string) => boolean) => {
    const info = taskQueue(cards, gates, given);
    notice.hidden = !partial;
    if (notice.textContent !== partial) notice.textContent = partial;
    details.hidden = !info.rows.length && !partial;
    const range = partial ? '已知' : '';
    const text = info.rows.length ? `任务队列 · ${range}${info.todo} 项待办，涉及 ${info.waiting} 张卡 · ${info.unread} 张未读` : '任务队列 · 范围待核对';
    if (summary.textContent !== text) summary.textContent = text;
    syncRows(list, info.rows, row => {
      const item = node('li', 'home-line');
      const copy = node('div', 'home-row-text');
      copy.append(node('strong', '', row.group + ' · ' + row.title),
        node('span', 'home-sub', [row.project, row.workId, row.detail, stale(row.project) ? '旧结果，只读' : ''].filter(Boolean).join(' · ')));
      item.append(copy);
      return item;
    }, row => stale(row.project));
    return info.rows;
  };
}
