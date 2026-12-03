import { isValidWorkId, auditSurfaceLabel, formatAuditTime, type AuditEvent, type HandoverAnnotation } from './workbench.ts';

type Decision = 'accepted' | 'rejected';
type Change = { id: string; before?: Decision; after?: Decision };

export class ReviewDraft {
  private past: Change[] = [];
  private future: Change[] = [];
  private readonly staged = new Map<string, Decision>();
  get canUndo() { return this.past.length > 0; }
  get canRedo() { return this.future.length > 0; }
  change(id: string, decision: Decision, original: HandoverAnnotation['decision']) {
    const before = this.staged.get(id);
    if ((before ?? original) === decision) return;
    const after = decision === original ? undefined : decision;
    this.past.push({ id,before,after });
    // shortcut: keep 256 local undo steps (backend caps annotations at 256), expand if review scope grows.
    if (this.past.length > 256) this.past.shift();
    this.future = [];
    this.set(id,after);
  }
  private set(id: string, value?: Decision) {
    if (value) this.staged.set(id,value);
    else this.staged.delete(id);
  }
  undo() {
    const old = this.past.pop();
    if (old) { this.future.push(old); this.set(old.id,old.before); }
  }
  redo() {
    const next = this.future.pop();
    if (next) { this.past.push(next); this.set(next.id,next.after); }
  }
  decisions(annotations: readonly HandoverAnnotation[]) {
    return annotations.flatMap((item) => {
      const decision = this.staged.get(item.id);
      return decision && item.decision !== decision ? [{ id:item.id, decision }] : [];
    });
  }
  project(annotations: readonly HandoverAnnotation[]) {
    return annotations.map((item) => ({ ...item, decision:this.staged.get(item.id) ?? item.decision }));
  }
}

export function handoverPreview(source: string, annotations: readonly HandoverAnnotation[]) {
  if (source.length > 65536) return { text:null, issue:'正文超出后端支持的 64 KiB 上限。' };
  const lines = source.split(/\r?\n/);
  if (source === '' || source.endsWith('\n')) lines.pop();
  const inserts = new Map<number, string[]>();
  const cuts: [number, number][] = [];
  const invalid = { text:null, issue:'已接受的动作超出正文范围，无法预览。' };
  for (const item of annotations) {
    if (item.decision !== 'accepted' || item.op === 'comment') continue;
    const start = item.line_start, end = item.line_end;
    if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end < start || end > lines.length) return invalid;
    if (item.op === 'insert') {
      if (start !== end || !item.text || item.text.length > 4096) return invalid;
      const group = inserts.get(start) ?? [];
      group.push(item.text);
      inserts.set(start,group);
    } else if (item.op === 'strike' && start > 0) cuts.push([start,end]);
    else return invalid;
  }
  cuts.sort((a,b) => a[0]-b[0]);
  for (let i=1;i<cuts.length;i+=1) if (cuts[i-1][1]>=cuts[i][0]) {
    return { text:null, issue:'已接受的划掉区间重叠：L' + cuts[i][0] + '–L' + Math.min(cuts[i-1][1],cuts[i][1]) };
  }
  const output = [...(inserts.get(0) ?? [])];
  let cursor = 0;
  for (const [i,line] of lines.entries()) {
    const no = i+1;
    if (!cuts[cursor] || no < cuts[cursor][0]) output.push(line);
    if (no === cuts[cursor]?.[1]) cursor += 1;
    const after = inserts.get(no);
    if (after) for (const text of after) output.push(text);
  }
  return { text:output.join('\n'), issue:'' };
}

export function filterReview(annotations: readonly HandoverAnnotation[], filter: string) {
  return annotations.filter((item) => !filter || (filter === 'pending' ? item.decision === 'pending' : item.op === filter));
}

export function groupCalls(entries: readonly AuditEvent[]) {
  const groups = new Map<string, AuditEvent[]>();
  for (const item of entries) {
    const id = typeof item.work_id === 'string' ? item.work_id.trim() : '';
    const key = isValidWorkId(id) ? id : '';
    const rows = groups.get(key) ?? [];
    rows.push(item);
    groups.set(key,rows);
  }
  return groups;
}

export function callRisk(item: AuditEvent) {
  if (item.verdict === 'block') return { text:'高风险 · 已阻断', state:'failed' };
  if (item.verdict === 'confirm' || item.risk_flags?.length) return { text:'需复核', state:'waiting_approval' };
  return item.verdict === 'allow' ? { text:'常规', state:'idle' } : { text:'风险未知', state:'waiting_approval' };
}

export function exportCalls(entries: readonly AuditEvent[]) {
  const rows = ['Calls 脱敏摘要 · ' + entries.length + ' 条', '时间\t工作号\t类别\t状态\t风险标记数'];
  for (const [key,items] of groupCalls(entries)) for (const item of items) {
    // Never export free text, host, actor, risk names, path, target, or backend error.
    const surface = ['mcp','git_gate','clean','handover','help','pod','agy'].includes(item.surface)
      ? auditSurfaceLabel(item.surface) : '其他';
    const verdict = ['allow','block','confirm'].includes(item.verdict) ? item.verdict : '未知';
    rows.push([formatAuditTime(item.ts),key || '—',surface,verdict,item.risk_flags?.length ?? 0].join('\t'));
  }
  return rows.join('\n');
}

export function latencyRank<T extends { delay?: number | null; alive?: boolean | null }>(nodes: readonly T[]): T[] {
  const score = (node: T) => node.alive === false ? Infinity :
    typeof node.delay === 'number' && Number.isFinite(node.delay) && node.delay >= 0 ? node.delay : Number.MAX_VALUE;
  return [...nodes].sort((a,b) => score(a)-score(b));
}

export function egressHealth(listening: boolean, gate?: boolean | null) {
  if (!listening) return { state:'failed', label:'出口未就绪 · 检查本机代理监听后刷新。' };
  if (gate === true) return { state:'passed', label:'已核验 · 当前出口符合固定基线。' };
  if (gate === false) return { state:'failed', label:'出口偏离基线 · 暂停 Cage，检查固定节点后重试。' };
  return { state:'waiting_approval', label:'正在等待独立核验；未把监听状态当作出口合规。' };
}
