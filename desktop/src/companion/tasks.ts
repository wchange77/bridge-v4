import { runKey, cardState, type CardView, type VesselView } from '../home-logic.ts';
import type { QueueRow } from '../home-queue.ts';

export type Panel = 'task' | 'progress' | 'evidence' | 'diff' | 'thread' | 'web' | 'gate';
export type Filter = '全部' | '待处理' | '收藏';
export interface Work extends QueueRow {
  stale: boolean;
  canShare: boolean;
  canDiscuss: boolean;
  status: string;
  changes: string;
  execution: string;
  proof: string;
}

// 预览只拿队列和本次执行已确认的字段。文件内容、回答和完整讨论都等明确打开才读。
export function previews(rows: readonly QueueRow[], cards: readonly CardView[], vessel: VesselView | null,
  stale: (project: string) => boolean): Work[] {
  const runs = new Map(cards.map(card => [runKey(card), card]));
  return rows.map(row => {
    const card = row.run ? runs.get(row.run) : undefined;
    const old = !vessel?.connected || !vessel.scope || !!vessel.auth_expired || stale(row.project);
    const check = card?.checked;
    const files = check?.files;
    const change = files?.reduce((sum, f) => [sum[0] + f.insertions, sum[1] + f.deletions], [0, 0]);
    const receipt = card?.receipt ? '已收到回执' : '回执待核对';
    return {
      ...row, stale: old, canShare: !old && vessel.projects.includes(row.project),
      canDiscuss: !old && !!vessel.scope,
      status: old ? '旧结果，只读' : row.gate ? row.group : card ? cardState(card).label : row.group,
      changes: files && change ? `${files.length} 个文件　+${change[0]}  −${change[1]}` : '查看差异',
      execution: [card?.device, card?.agent, card?.round ? '第 ' + card.round + ' 轮' : ''].filter(Boolean).join(' · '),
      proof: [check ? (check.passed ? '本机验收通过' : '本机验收未过') : '未见本机验收', receipt].join(' · '),
    };
  });
}

export function selectWork(items: readonly Work[], query: string, filter: Filter, stars: Set<string>) {
  const term = query.toLowerCase().trim();
  return items.filter(row => (filter === '全部' || (filter === '收藏' ? stars.has(row.key) : row.gate))
    && (!term || [row.project, row.workId, row.title, row.detail].some(text => text.toLowerCase().includes(term))));
}
