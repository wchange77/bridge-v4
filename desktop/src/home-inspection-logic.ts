import { runKey, type CardView } from './home-logic.ts';

export type InspectionCard = CardView & { base_sha?: string; device?: string; round?: number; receipt?: boolean };
export type Range = 'handback' | 'workspace' | 'round';
export interface DiffLine { before: number | null; after: number | null; text: string }
interface File { path: string; status: string }
export interface Snapshot {
  scope: string; project: string; work_id: string; run_id: string; device: string | null; round: number;
  range: Range; base: string; head: string | null; version: string; files: File[]; partial: boolean;
  detail: { index: number; lines?: DiffLine[]; reason?: string } | null;
  check: { commit: string; command: string[]; passed: boolean; exit_code: number | null; output_sha256: string;
    current: boolean; selected: boolean; receipt: boolean; at: number } | null;
}

export const hash = (value: string) => typeof value === 'string' && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(value);
export const sha256 = (value: string) => hash(value) && value.length === 64;

export function identity(card: InspectionCard, result: Pick<Snapshot, 'scope' | 'project' | 'work_id' | 'run_id' | 'round' | 'device'>) {
  return !!card.scope && !!card.run_id && result?.scope === card.scope && result.run_id === card.run_id &&
    result.project === card.project && result.work_id === card.work_id &&
    (card.round == null || result.round === card.round) && (!card.device || card.device === result.device);
}

export function matches(card: InspectionCard, result: Snapshot, range: Range, file?: { index: number; version: string }) {
  if (!identity(card, result) || result.range !== range || !hash(result.base) || !sha256(result.version) ||
      !Array.isArray(result.files) || (range === 'workspace' ? result.head !== null : !result.head || !hash(result.head))) return false;
  if (range === 'round' && !(result.round > 0)) return false;
  if (range === 'handback') {
    const review = card.kind === 'review';
    const base = review ? card.review?.base_sha : card.base_sha;
    const head = review ? card.review?.head_sha : card.checked?.commit;
    if (!base || result.base !== base || !head || result.head !== head) return false;
  }
  return file ? result.version === file.version && result.detail?.index === file.index &&
    Number.isSafeInteger(file.index) && !!result.files[file.index] : result.detail == null;
}

export function evidence(card: InspectionCard, data: Snapshot): string {
  const result = data.check;
  const known = card.checked;
  if (!result || !known) return '本卡没有可核实的测试记录。';
  if (!sha256(result.output_sha256) || result.output_sha256 !== known.output_sha256 ||
      result.commit !== known.commit || result.exit_code !== known.exit_code || result.at !== known.at ||
      JSON.stringify(result.command) !== JSON.stringify(card.criteria)) return '验收依据有变化，请重新核对。';
  if (data.head !== known.commit || !result.selected) {
    return '现有验收对应 ' + known.commit.slice(0, 12) + '，不适用于这个范围。';
  }
  const passed = result.passed === true && known.passed && known.exit_code === 0;
  const status = passed ? '本机验收通过' : '本机验收未通过';
  const receipt = passed && result.receipt && card.receipt === true ? '已核实这次交回回执' : '未核实这次交回回执';
  const now = result.current ? '' : ' · 当前工作树提交不同或未核实';
  return [status + ' · ' + receipt + now, result.command.join(' ') + ' · 退出码 ' + (known.exit_code ?? '未知'),
    '输出 SHA-256 ' + result.output_sha256].join('\n');
}

export interface Anchor {
  owner: string; round: number; range: Range; base: string; head: string;
  path: string; before: number | null; after: number | null;
}

export function anchor(card: InspectionCard, snapshot: Snapshot, line: DiffLine): Anchor | null {
  const detail = snapshot.detail;
  if (!detail || !snapshot.head || !identity(card, snapshot) || !snapshot.files[detail.index] ||
      !detail.lines?.some(entry => entry.before === line.before && entry.after === line.after)) return null;
  return { owner: runKey(card), round: snapshot.round, range: snapshot.range, base: snapshot.base, head: snapshot.head,
    path: snapshot.files[detail.index].path, before: line.before, after: line.after };
}

export function locate(note: Anchor, card: InspectionCard, snapshot: Snapshot) {
  if (note.owner !== runKey(card) || !identity(card, snapshot)) return 'hidden';
  if (note.round !== snapshot.round || note.range !== snapshot.range ||
      note.base !== snapshot.base || note.head !== snapshot.head) return 'previous';
  const detail = snapshot.detail;
  if (!detail || snapshot.files[detail.index]?.path !== note.path) return 'other-file';
  return detail.lines?.some(row => row.before === note.before && row.after === note.after) ? 'here' : 'previous';
}
