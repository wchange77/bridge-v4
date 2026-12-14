// 只在本次登录和这张卡内恢复引用。摘要不进草稿，每次换视图重新核对。
export type DiscussionCard = { scope: string; project: string; work_id: string };
export type Identity = { thread_id: number; member_id: string };
export type Reference = { offset: number; source_id: string; sha256?: string };
export type Draft = { target: Reference; text: string; request_id?: string; batch?: string; head?: string };
export type Memo = { identity?: Identity; focus?: Reference; draft?: Draft };
export const kinds = {
  goal:'目标', progress:'进展', summary:'说明', receipt:'验收回执', handover:'交接定稿', followup:'追问',
};
export interface Source {
  source_id: string; work_id: string; kind: keyof typeof kinds; summary: string;
  at: number | null; sha256: string; target_id?: string;
}
export interface Page extends DiscussionCard, Identity {
  offset: number; next_offset: number | null; sources: Source[];
  confirmed: { message_id: number; source_id: string; request_id: string; target_id: string } | null;
}
export type Read = { op: 'read'; offset: number; source_id?: string; thread_id?: number };
export type Ask = {
  op: 'ask'; offset: number; thread_id: number; target_id: string; target_sha256: string;
  request_id: string; text: string;
};
const hex = (value: unknown) => typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
const positive = (value: number) => Number.isSafeInteger(value) && value > 0;
export const bytes = (text: string) => new TextEncoder().encode(text).length;
export const key = (card: DiscussionCard) => JSON.stringify([card.scope,card.project,card.work_id]);
export const ref = (source: Source, offset: number): Reference =>
  ({ offset,source_id:source.source_id,sha256:source.sha256 });
export function locate(page: Page, target: Reference) {
  return page.sources.find(item => item.source_id === target.source_id &&
    (!target.sha256 || item.sha256 === target.sha256));
}

export function fits(card: DiscussionCard, identity: Identity | undefined, page: Page, query: Read | Ask) {
  if (!page || !card.scope || key(page) !== key(card) || !positive(page.thread_id) ||
      typeof page.member_id !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9_-]{0,79}$/.test(page.member_id) ||
      (identity && (page.thread_id !== identity.thread_id || page.member_id !== identity.member_id)) ||
      (query.thread_id !== undefined && query.thread_id !== page.thread_id) ||
      !Number.isSafeInteger(page.offset) || page.offset < 0 || page.offset > 4294967295 || page.offset % 100 !== 0 ||
      (page.next_offset !== null && page.next_offset !== page.offset + 100) ||
      !Array.isArray(page.sources) || page.sources.length > 103) return false;
  const ids = new Set<string>();
  for (const s of page.sources) {
    if (!s || !Object.hasOwn(kinds,s.kind) || !hex(s.source_id) || !hex(s.sha256) ||
        ids.has(s.source_id) || s.work_id !== card.work_id ||
        (s.at === null ? s.kind !== 'receipt' : !positive(s.at) || s.at > 253402300799) ||
        typeof s.summary !== 'string' || !s.summary.trim() || [...s.summary].length > 320 ||
        (s.kind === 'followup' ? !hex(s.target_id) || s.target_id === s.source_id : s.target_id != null)) return false;
    ids.add(s.source_id);
  }
  if (query.op === 'read') return page.confirmed === null && (query.source_id ?
    ids.has(query.source_id) && page.offset >= query.offset : query.offset === page.offset);
  const ack = page.confirmed;
  return !!ack && positive(ack.message_id) && ack.request_id === query.request_id && ack.target_id === query.target_id &&
    page.sources.some(s => s.kind === 'followup' && s.source_id === ack.source_id &&
      s.target_id === query.target_id && s.summary === [...query.text.trim()].slice(0,320).join(''));
}

export function prepare(page: Page, draft: Draft, blocked: boolean): Ask | null {
  const target = locate(page,draft.target);
  if (blocked || !target || target.sha256 !== draft.target.sha256 ||
      !draft.text.trim() || bytes(draft.text) > 8192) return null;
  // 请求号先写到原稿，断线或关掉抽屉后也不能自动换号。
  draft.request_id ??= draft.batch ?? Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2,'0')).join('');
  return { op:'ask', offset:page.offset, thread_id:page.thread_id, text:draft.text,
    request_id:draft.request_id, target_id:target.source_id, target_sha256:target.sha256 };
}
