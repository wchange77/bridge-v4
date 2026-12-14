import type { GoalInput } from './home-compose.ts';
import type { CardView } from './home-logic.ts';
import { invoke } from './native.ts';

export interface Origin { scope: string; project: string }
interface Request { request_id: string; digest: string }
interface Receipt {
  project_id: string; work_id: string; to_member: string; status: 'offered' | 'accepted' | 'returned';
}

const key = ({ scope, project }: Origin) => 'bridge:card:' + scope + '/' + project;

// 只在磁盘上记原请求号和摘要。目标、收件人、问题草稿都不落盘。
export function pendingRequest(origin: Origin): Request | null {
  const value = localStorage.getItem(key(origin));
  if (value === null) return null;
  const saved: Request = JSON.parse(value);
  if (!saved?.request_id || !saved.digest) throw new Error('原出卡记录不完整，请先核对舰艇上的卡。');
  return saved;
}

export function finishRequest(origin: Origin, saved: Request) {
  if (pendingRequest(origin)?.request_id === saved.request_id) localStorage.removeItem(key(origin));
}

function verify(receipt: Receipt, origin: Origin) {
  if (receipt?.project_id !== origin.project || !receipt.work_id || !receipt.to_member) {
    throw new Error('原卡信息尚未核实，请用原请求号重查。');
  }
  return receipt;
}

export async function lookupRequest(origin: Origin, saved: Request) {
  const result = await invoke<Receipt | null>('card_give_lookup', { ...origin, request_id: saved.request_id });
  return result === null ? null : verify(result, origin);
}

type Created = { receipt: Receipt; recovered: boolean } | { card: CardView };
export async function sendRequest(origin: Origin, input: GoalInput, current: () => boolean): Promise<Created | null> {
  const { goal, to_member, check } = input;
  const encoded = new TextEncoder().encode(JSON.stringify([to_member, goal, check ?? null]));
  const hash = await crypto.subtle.digest('SHA-256', encoded);
  const digest = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, '0')).join('');
  if (!current()) return null;
  let saved = pendingRequest(origin);
  if (saved) {
    if (saved.digest !== digest) throw new Error('原请求的收件人、目标或验收方式已变更。请先核对原卡，或确认另起任务。');
    const receipt = await lookupRequest(origin, saved);
    if (!current()) return null;
    if (receipt) {
      if (to_member && receipt.to_member !== to_member) throw new Error('原卡收件人不符，请核对。');
      if (!to_member && receipt.status !== 'returned') {
        throw new Error('已找回原卡，尚未核实启动。请查看原卡或点「继续原卡」。');
      }
      finishRequest(origin, saved);
      return { receipt, recovered: true };
    }
  } else {
    saved = { request_id: crypto.randomUUID(), digest };
    localStorage.setItem(key(origin), JSON.stringify(saved));
  }
  const args = { ...origin, goal, check, request_id: saved.request_id };
  if (to_member) {
    const receipt = verify(await invoke<Receipt>('card_give', { ...args, to_member }), origin);
    if (receipt.to_member !== to_member) throw new Error('原卡收件人不符，请核对。');
    if (!current()) return null;
    finishRequest(origin, saved);
    return { receipt, recovered: false };
  }
  const card = await invoke<CardView>('card_create', { ...args, agent: null });
  if (!current()) return null;
  if (card?.project !== origin.project || !card.work_id || card.scope !== origin.scope) throw new Error('原卡归属待核对。');
  finishRequest(origin, saved);
  return { card };
}
