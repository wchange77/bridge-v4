import { parseGoal } from './home-compose.ts';
import { invoke } from './native.ts';
import { runArgs, type CardView } from './home-logic.ts';

interface Link {
  work_id: string; paths: string[]; depends_on: string[]; required: boolean; agent: 'codex';
}
interface Child extends Link {
  to_member: string; phase: 'failed'|'running'|'queued'|'returned'; head_sha: string | null;
  status: 'offered'|'accepted'|'returned';
}
export interface Team {
  project: string; scope: string; work_id: string; run_id: string; member: string;
  recipients: string[]; round: number | null; head_sha: string | null; parent: Link | null;
  phase: Child['phase'] | null; blocked: string | null; children: Child[];
}
export function matchesTeam(card: CardView, data: Team) {
  return data?.project === card.project && data.scope === card.scope && data.work_id === card.work_id &&
    data.run_id === card.run_id && (data.round == null || data.round === card.round) &&
    Array.isArray(data.children) && Array.isArray(data.recipients);
}

export function returnStatus(children: Child[]) {
  const pending = children.filter(c => c.required && (c.phase !== 'returned' || !c.head_sha)).length;
  const active = children.filter(c => c.phase === 'running').length;
  const note = !children.length ? '还没有子任务' : pending ? '仍需 ' + pending + ' 项交回，主卡暂不能交回'
    : active ? '还有选做子任务在执行，主卡暂不能交回' : '必需项已交回，请核对结果并整合后复测';
  return '子任务执行中 ' + active + '/2 · ' + note;
}

export function childReason(row: Child, team: Team): string {
  switch (row.phase) {
    case 'failed': return '已停写，在子卡重试';
    case 'running': return '执行中';
    case 'returned': return row.head_sha ? '已交回 ' + row.head_sha.slice(0,12) : '回执待核实';
  }
  if (row.depends_on.some(id => !team.children.some(c => c.work_id === id && c.phase === 'returned' && c.head_sha))) return '等待依赖交回';
  const active = team.children.filter(c => c.phase === 'running');
  const overlaps = (a: string, b: string) => (a.toLowerCase()+'/').startsWith(b.toLowerCase()+'/');
  if (active.some(c => c.paths.some(a => row.paths.some(b => overlaps(a,b) || overlaps(b,a))))) return '等待同目录任务结束';
  if (active.length >= 2) return '已占满两条子任务执行线';
  return row.status === 'offered' ? '等待接单' : '可以开工';
}

export function childInput(team: Team, text: string, to: string, files: string, depends: string[], required: boolean) {
  const {input,error} = parseGoal(text,to);
  if (error) throw Error(error);
  if (!team.head_sha || !team.round || !team.recipients.includes(to) || team.parent) throw Error('请重新核对主卡和接卡成员。');
  const paths = files.split(/\r?\n/).map(s => s.trim()).filter(Boolean);
  if (!paths.length || paths.length > 32 || paths.length !== new Set(paths).size || paths.some(path =>
    new TextEncoder().encode(path).length > 240 || path.split('/').some(part => !part || part.startsWith('.') || part.endsWith(' ')
      || !/^[\p{L}\p{N} _().-]+$/u.test(part)))) throw Error('每行填写一个项目相对路径，最多 32 个，不能重名或跳出项目。');
  if (depends.some(id => !team.children.some(child => child.work_id === id))) throw Error('依赖已变更。');
  return { round:team.round, head_sha:team.head_sha, goal:input.goal, to_member:to, paths, depends_on:depends, required };
}

const slot = (card: CardView) => ['bridge:child',card.scope,card.project,card.work_id].join('/');
export interface Pending { request_id: string; digest: string }
export function pendingChild(card: CardView): Pending | null {
  const text = localStorage.getItem(slot(card));
  if (text === null) return null;
  const pending = JSON.parse(text);
  if (!pending?.request_id || !pending.digest) throw Error('子任务请求记录无效。');
  return pending;
}
export function releaseChild(card: CardView, saved: Pending) {
  if (pendingChild(card)?.request_id === saved.request_id) localStorage.removeItem(slot(card));
}

export async function submitChild(card: CardView, spec: ReturnType<typeof childInput> | null, current: () => boolean) {
  let saved = pendingChild(card);
  if (spec) {
    const bytes = new TextEncoder().encode(JSON.stringify(spec));
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256',bytes));
    if (!current()) return;
    const digest = Array.from(hash, n => n.toString(16).padStart(2,'0')).join('');
    saved = pendingChild(card);
    if (saved && saved.digest !== digest) throw Error('还有上一笔请求未核实，请先查回执。');
    if (!saved) {
      saved = { request_id:crypto.randomUUID(), digest };
      localStorage.setItem(slot(card), JSON.stringify(saved));
    }
  }
  if (!saved || !current()) return;
  const query = spec ? { action:'create',request_id:saved.request_id,...spec }
    : { action:'lookup',request_id:saved.request_id };
  const receipt = await invoke<{project_id:string;work_id:string;to_member:string} | null>('card_children',
    {...runArgs(card),query});
  if (!current()) return;
  if (!receipt && !spec) return null;
  if (!receipt?.work_id || receipt.project_id !== card.project || spec && receipt.to_member !== spec.to_member)
    throw Error('回执与子任务不一致，请查询原请求。');
  releaseChild(card,saved);
  return receipt;
}
