import type { TerminalChunk, TerminalOutput, TerminalState } from './native.ts';

export type Intent = 'orca' | 'cage' | 'git_diff' | 'manual';
export type Source = 'TXT' | 'REF' | 'SKILL' | 'KB';

export const intents = {
  orca: '启动 Orca 工作树',
  cage: '启动单槽 Claude Cage',
  git_diff: '查看本机 Git 差异',
  manual: '选择本机动作',
} satisfies Record<Intent, string>;

export const sources = { TXT: '目标', REF: '分支 / 文件', SKILL: '@skill', KB: '知识库' } satisfies Record<Source, string>;

export function updateTerminal(sessions: Map<number, TerminalState>, status: TerminalState) {
  if (sessions.get(status.id)?.state !== 'exited') sessions.set(status.id, status);
}

export function statusLine(connected: boolean, partners: number, waiting: number) {
  return `${connected ? '已连接' : '本机未连接'} · ${partners} 位伙伴 · ${waiting} 件待确认`;
}

export async function resolveIntent(text: string, classify: (text: string) => Promise<unknown>): Promise<Intent> {
  if (!text.trim()) return 'manual';
  try {
    const result = await classify(text.trim());
    if (result === 'orca' || result === 'cage' || result === 'git_diff') return result;
  } catch { /* The manual actions stay available while the LAN brain is offline. */ }
  return 'manual';
}

export function sourceValue(source: Source, value: string) {
  const clean = value.trim();
  return source === 'SKILL' && clean ? `@${clean.replace(/^@+/, '')}` : clean;
}

const SKILL_HANDLE = /^[A-Za-z0-9][A-Za-z0-9_./-]{0,79}$/;

export function skillMention(value: string, caret: number, selectionEnd = caret) {
  if (caret !== selectionEnd || !Number.isInteger(caret) || caret < 0 || caret > value.length) return;
  // The handle, '@' and one preceding Unicode code point need at most 83 units.
  const prefix = value.slice(Math.max(0,caret-83), caret);
  const match = /(?:^|[^\p{L}\p{N}_.\/+@-])@([A-Za-z0-9_./-]{0,80})$/u.exec(prefix);
  if (!match) return;
  const query = match[1];
  const suffix = /^[A-Za-z0-9_./-]*/.exec(value.slice(caret,caret+81))?.[0] ?? '';
  if (query.length + suffix.length > 80) return;
  return { start: caret - query.length - 1, end: caret + suffix.length, query };
}

export function skillOptions(query: string, handles: readonly string[], limit = 6) {
  const matches = [...new Set(handles.map((id) => id.replace(/^@/, '')))]
    .filter((id) => SKILL_HANDLE.test(id) && id.toLowerCase().startsWith(query.toLowerCase()));
  if (!matches.length && SKILL_HANDLE.test(query)) matches.push(query);
  return matches.slice(0, limit).map((id) => '@' + id);
}

/** 按稳定行键恢复键盘焦点；前序行移除后不跳到别的会话，当前行消失也不误聚焦邻居。 */
export function restoredFocusKey(keys: readonly string[], activeKey?: string | null) {
  return activeKey && keys.includes(activeKey) ? activeKey : undefined;
}

export function needsEgressConfirm(groupName: string, egressLabel?: string | null) {
  return Boolean(egressLabel?.trim()) || groupName.trim().toUpperCase() === 'OPENAI';
}

export function proxySelectConfirmText(
  groupName: string,
  targetNode: string,
  egressLabel: string | null | undefined,
  cageActive: boolean,
) {
  if (!targetNode) {
    return {
      action: '恢复代理分组自动选路',
      target: groupName,
      scope: '取消固定节点，交回分组自动测速选择',
    };
  }
  const egressSensitive = needsEgressConfirm(groupName, egressLabel);
  if (egressSensitive || cageActive) {
    return {
      action: egressSensitive ? '切换固定出口节点' : '切换代理节点',
      target: `${groupName} → ${targetNode}`,
      scope: '警告：切换出口节点会改变本机公网出口，运行中或待机的 Claude Cage 将因出口偏离基线而触发熔断！确认继续切换吗？',
    };
  }
  return {
    action: '切换代理节点',
    target: `${groupName} → ${targetNode}`,
    scope: '仅修改本机代理运行时选择，不修改只读配置文件',
  };
}

export function validateTailscaleHealAction(action: string): 'clear_exit' | 'up' | null {
  const trimmed = action.trim();
  return trimmed === 'clear_exit' || trimmed === 'up' ? trimmed : null;
}

export function validateTailscalePingTarget(target: string) {
  const trimmed = target.trim();
  return trimmed.length > 0
    && trimmed.length <= 128
    && !trimmed.startsWith('-')
    && /^[A-Za-z0-9._:-]+$/.test(trimmed);
}

export function formatDelayMs(delay: number | null | undefined) {
  return typeof delay === 'number' && Number.isFinite(delay) && delay > 0 ? `${Math.round(delay)} ms` : '—';
}

export function egressPrefillValues(
  currentIp: string,
  currentAsn: string,
  detected: { ip?: string | null; asn?: number | null } | null | undefined,
  forceOverwrite: boolean,
) {
  const nextIp = detected?.ip?.trim() ?? '';
  const nextAsn = typeof detected?.asn === 'number' && Number.isInteger(detected.asn) && detected.asn > 0
    ? String(detected.asn)
    : '';
  if (!nextIp || !nextAsn) return { ip: currentIp, asn: currentAsn, applied: false };
  if (!forceOverwrite && (currentIp.trim() !== '' || currentAsn.trim() !== '')) {
    return { ip: currentIp, asn: currentAsn, applied: false };
  }
  return { ip: nextIp, asn: nextAsn, applied: true };
}

export type DiffLineKind = 'meta' | 'hunk' | 'add' | 'del' | 'text';

export interface DiffLine {
  kind: DiffLineKind;
  text: string;
}

export interface DiffWindow {
  hash: string;
  total_lines: number;
  start: number;
  lines: DiffLine[];
}

export interface DiffWindowRange {
  start: number;
  end: number;
  topPx: number;
  bottomPx: number;
}

const DIFF_META_RE = /^(diff |index |--- |\+\+\+ |new file|deleted file|rename |similarity |Binary )/;

export function classifyDiffLine(line: string): DiffLineKind {
  if (DIFF_META_RE.test(line)) return 'meta';
  if (line.startsWith('@@')) return 'hunk';
  if (line.startsWith('+')) return 'add';
  if (line.startsWith('-')) return 'del';
  return 'text';
}

export function diffWindowRange(
  scrollTop: number,
  viewportHeight: number,
  lineHeight: number,
  totalLines: number,
  overscan = 16,
): DiffWindowRange {
  const total = Number.isFinite(totalLines) ? Math.max(0, Math.floor(totalLines)) : 0;
  if (total === 0 || !Number.isFinite(lineHeight) || lineHeight <= 0) {
    return { start: 0, end: 0, topPx: 0, bottomPx: 0 };
  }
  const viewport = Number.isFinite(viewportHeight) && viewportHeight > 0 ? viewportHeight : 0;
  const pad = Number.isFinite(overscan) && overscan >= 0 ? Math.floor(overscan) : 16;
  const maxScroll = Math.max(0, total * lineHeight - viewport);
  const clampedTop = Math.max(0, Math.min(Number.isFinite(scrollTop) ? scrollTop : 0, maxScroll));
  const firstVisible = Math.floor(clampedTop / lineHeight);
  const lastVisibleEnd = Math.ceil((clampedTop + viewport) / lineHeight);
  const start = Math.max(0, Math.min(total, firstVisible - pad));
  const end = Math.max(start, Math.min(total, lastVisibleEnd + pad));
  return {
    start,
    end,
    topPx: start * lineHeight,
    bottomPx: (total - end) * lineHeight,
  };
}

export interface TerminalFrameAction {
  reset: boolean;
  nextOffset: number;
  bytes: readonly number[];
}

export function reconcileTerminalFrame(
  currentOffset: number,
  start: number,
  end: number,
  bytes: readonly number[],
): TerminalFrameAction {
  if (start > currentOffset) {
    return { reset: true, nextOffset: end, bytes };
  }
  if (end <= currentOffset) {
    return { reset: false, nextOffset: currentOffset, bytes: [] };
  }
  const skip = currentOffset - start;
  if (skip <= 0) {
    return { reset: false, nextOffset: end, bytes };
  }
  return {
    reset: false,
    nextOffset: end,
    bytes: skip < bytes.length ? bytes.slice(skip) : [],
  };
}

export function terminalPollDelay(emptyPolls: number) {
  if (emptyPolls <= 0) return 75;
  return Math.min(5000, 150 * 2 ** Math.min(emptyPolls - 1, 6));
}

export interface TerminalStreamHost {
  read(id: number, offset: number): Promise<TerminalOutput>;
  write(bytes: Uint8Array): Promise<void>;
  reset(rolledOver: boolean): void;
  closed(): void;
}

/** 终端追平与事件推送状态机：分页追平独立于空闲轮询定时器，防止追平中途收到推送而卡死。 */
export class TerminalStream {
  private readonly host: TerminalStreamHost;
  private selected?: number;
  private offset = 0;
  private generation = 0;
  private shown = false;
  private pollTimer?: ReturnType<typeof setTimeout>;
  private eventDriven = false;
  private catchingUp = false;
  private emptyPolls = 0;
  private failures = 0;
  private pendingChunks: TerminalChunk[] = [];

  constructor(host: TerminalStreamHost) {
    this.host = host;
  }

  get currentOffset() {
    return this.offset;
  }

  setEventDriven(enabled: boolean) {
    this.eventDriven = enabled;
    if (enabled && !this.catchingUp && !this.failures) this.stopPoll();
    if (!enabled) this.reconnect();
  }

  reconnect() {
    if (!this.shown || this.selected === undefined || this.catchingUp) return;
    void this.catchUp(this.generation);
  }

  push(chunk: TerminalChunk) {
    if (!this.eventDriven) this.setEventDriven(true);
    if (!this.shown || chunk.id !== this.selected) return;
    if (chunk.start > this.offset && !this.failures) this.reconnect();
    if (this.catchingUp) {
      if (this.pendingChunks.length >= 256) this.pendingChunks.shift();
      this.pendingChunks.push(chunk);
      return;
    }
    if (chunk.start > this.offset) return; // A retry is already scheduled; replay by offset instead.
    void this.applyFrame(chunk.start, chunk.end, chunk.bytes);
  }

  show(shown: boolean) {
    if (this.shown === shown) return;
    this.shown = shown;
    this.stopPoll();
    this.catchingUp = false;
    this.pendingChunks = [];
    this.emptyPolls = 0;
    const generation = ++this.generation;
    if (shown && this.selected !== undefined) {
      void this.catchUp(generation);
    }
  }

  select(id?: number) {
    if (this.selected === id) return;
    this.selected = id;
    this.stopPoll();
    this.catchingUp = false;
    this.pendingChunks = [];
    this.emptyPolls = 0;
    this.failures = 0;
    this.offset = 0;
    this.host.reset(false);
    const generation = ++this.generation;
    if (this.shown && id !== undefined) {
      void this.catchUp(generation);
    }
  }

  dispose() {
    this.stopPoll();
    this.catchingUp = false;
    this.pendingChunks = [];
    this.generation += 1;
  }

  private stopPoll() {
    if (this.pollTimer !== undefined) {
      clearTimeout(this.pollTimer);
      this.pollTimer = undefined;
    }
  }

  private applyFrame(start: number, end: number, bytes: readonly number[]): Promise<void> | undefined {
    const action = reconcileTerminalFrame(this.offset, start, end, bytes);
    if (action.reset) this.host.reset(true);
    this.offset = action.nextOffset;
    if (!action.bytes.length) return undefined;
    return this.host.write(Uint8Array.from(action.bytes));
  }

  private async catchUp(generation: number) {
    const id = this.selected;
    if (!this.shown || id === undefined || generation !== this.generation) return;
    this.stopPoll();
    this.catchingUp = true;
    try {
      let lastBytes = 0;
      while (this.shown && this.selected === id && generation === this.generation) {
        const prevOffset = this.offset;
        const frame = await this.host.read(id, this.offset);
        if (generation !== this.generation || !this.shown || this.selected !== id) return;
        const written = this.applyFrame(frame.start, frame.end, frame.bytes);
        if (written) await written;
        if (generation !== this.generation || !this.shown || this.selected !== id) return;
        lastBytes = frame.bytes.length;
        if (lastBytes < 65536 || this.offset <= prevOffset) break;
        await new Promise<void>((resolve) => setTimeout(resolve, 0));
      }
      if (generation !== this.generation || !this.shown || this.selected !== id) return;
      this.catchingUp = false;
      this.failures = 0;
      const queued = this.pendingChunks;
      this.pendingChunks = [];
      for (const chunk of queued) {
        if (generation !== this.generation || !this.shown || chunk.id !== this.selected) break;
        void this.applyFrame(chunk.start, chunk.end, chunk.bytes);
      }
      if (this.eventDriven) return;
      this.emptyPolls = lastBytes > 0 ? 0 : this.emptyPolls + 1;
      this.pollTimer = setTimeout(() => void this.catchUp(generation), terminalPollDelay(this.emptyPolls));
    } catch {
      if (generation === this.generation) {
        this.catchingUp = false;
        this.pendingChunks = [];
        if (++this.failures === 1) this.host.closed();
        this.pollTimer = setTimeout(() => void this.catchUp(generation), terminalPollDelay(this.failures));
      }
    }
  }
}

export type HandoverOp = 'strike' | 'comment' | 'insert';
export type HandoverDecisionKind = 'pending' | 'accepted' | 'rejected';
export type HandoverStatus = 'draft' | 'in_review' | 'finalized';

export interface HandoverAnnotation {
  id: string;
  op: HandoverOp;
  line_start: number;
  line_end: number;
  text?: string | null;
  author: string;
  decision: HandoverDecisionKind;
  created_at?: number;
}

export interface HandoverSummary {
  project_id: string;
  work_id: string;
  title: string;
  author: string;
  status: HandoverStatus;
  annotation_count: number;
  pending_count: number;
  final_sha256?: string | null;
  created_at?: number;
  updated_at?: number;
}

export interface HandoverDoc {
  project_id: string;
  work_id: string;
  title: string;
  author: string;
  source_markdown: string;
  recall_ids: string[];
  status: HandoverStatus;
  annotations: HandoverAnnotation[];
  final_markdown?: string | null;
  final_sha256?: string | null;
  created_at?: number;
  updated_at?: number;
}

export interface HandoverAnnotationDraft {
  op: HandoverOp;
  line_start: number;
  line_end: number;
  text: string | null;
}

const WORK_ID_RE = /^wk-\d{8}-\d{4}-[0-9a-f]{4}$/;
const RECALL_ID_RE = /^rc-[0-9a-f]{16}$/;
const utf8Bytes = (text: string) => new TextEncoder().encode(text).length;

export function isValidWorkId(value: string) {
  return WORK_ID_RE.test(value.trim());
}

export function isValidRecallId(value: string) {
  return RECALL_ID_RE.test(value.trim());
}

export function parseRecallIdList(raw: string): { ok: true; ids: string[] } | { ok: false; error: string } {
  const parts = raw.split(/[\s,，]+/).map((item) => item.trim()).filter(Boolean);
  if (parts.length > 32) return { ok: false, error: '召回引用最多 32 个' };
  for (const part of parts) {
    if (!isValidRecallId(part)) return { ok: false, error: `召回编号格式无效：${part}` };
  }
  return { ok: true, ids: [...new Set(parts)] };
}

export function validateHandoverAnnotation(
  op: string,
  lineStart: number,
  lineEnd: number,
  text: string | null | undefined,
  totalLines: number,
): { ok: true; payload: HandoverAnnotationDraft } | { ok: false; error: string } {
  if (op !== 'strike' && op !== 'comment' && op !== 'insert') {
    return { ok: false, error: '仅允许划掉、批注或新增三种结构化动作' };
  }
  if (!Number.isInteger(totalLines) || totalLines < 1) {
    return { ok: false, error: '交接单正文为空，无法批注' };
  }
  if (!Number.isInteger(lineStart) || !Number.isInteger(lineEnd)) {
    return { ok: false, error: '行号必须为整数' };
  }
  const rawText = typeof text === 'string' ? text : '';
  const trimmed = rawText.trim();
  if (op === 'strike') {
    if (lineStart < 1 || lineEnd < lineStart || lineEnd > totalLines) {
      return { ok: false, error: `划掉行号须在 1–${totalLines} 之间且起止有效` };
    }
    if (trimmed.length > 0) {
      return { ok: false, error: '划掉动作不能携带正文文本' };
    }
    return { ok: true, payload: { op: 'strike', line_start: lineStart, line_end: lineEnd, text: null } };
  }
  if (op === 'comment') {
    if (lineStart < 1 || lineEnd < lineStart || lineEnd > totalLines) {
      return { ok: false, error: `批注行号须在 1–${totalLines} 之间且起止有效` };
    }
    if (!trimmed) return { ok: false, error: '批注必须填写说明内容' };
    if (utf8Bytes(trimmed) > 2048) return { ok: false, error: '批注内容超过 2048 字节上限' };
    return { ok: true, payload: { op: 'comment', line_start: lineStart, line_end: lineEnd, text: trimmed } };
  }
  if (lineStart < 0 || lineStart > totalLines) {
    return { ok: false, error: `新增锚点行号须在 0–${totalLines} 之间（0 表示首行前）` };
  }
  if (lineEnd !== lineStart) {
    return { ok: false, error: '新增动作的起止行号必须一致' };
  }
  if (!trimmed) return { ok: false, error: '新增动作必须填写插入文本' };
  if (utf8Bytes(trimmed) > 4096) return { ok: false, error: '新增内容超过 4096 字节上限' };
  return { ok: true, payload: { op: 'insert', line_start: lineStart, line_end: lineStart, text: trimmed } };
}

export const handoverOpLabel: Record<HandoverOp, string> = {
  strike: '划掉',
  comment: '批注',
  insert: '新增',
};

export const handoverStatusLabel: Record<HandoverStatus, string> = {
  draft: '草稿',
  in_review: '审批中',
  finalized: '已定稿',
};

export function handoverReview(doc: HandoverDoc) {
  const annotations = Array.isArray(doc.annotations) ? doc.annotations : [];
  return {
    annotations,
    pending: annotations.filter((ann) => ann.decision === 'pending').length,
    finalText: doc.status === 'finalized' && typeof doc.final_markdown === 'string' ? doc.final_markdown : null,
  };
}

export const handoverDecisionLabel: Record<HandoverDecisionKind, string> = {
  pending: '待定',
  accepted: '已接受',
  rejected: '已驳回',
};

export type AgyMode = 'acp' | 'delegate';

export interface AgyProbe {
  installed: boolean;
  version: string | null;
  acp_supported: boolean;
}

export interface AgyDelegateResult {
  ok: boolean;
  summary: string;
  recall_id: string | null;
  total_bytes: number;
  truncated: boolean;
  exit_code: number | null;
}

export function formatAgyProbe(probe: AgyProbe | null) {
  if (!probe) {
    return { state: 'idle' as const, badge: '未检测', detail: '点击刷新以检测本机 agy CLI 版本与 ACP 支持', canAcp: false, canDelegate: false };
  }
  if (!probe.installed) {
    return { state: 'failed' as const, badge: '未安装', detail: '本机未检测到 agy 命令；请先安装官方 Antigravity CLI 并以个人订阅登录。', canAcp: false, canDelegate: false };
  }
  const version = probe.version?.trim() || '版本未知';
  if (probe.acp_supported) {
    return {
      state: 'passed' as const,
      badge: `已就绪 · ${version}`,
      detail: '支持 agy acp 轻外壳（Worktree）与 agy -p 整机子代理外包 · 仅用个人订阅，不碰凭证。',
      canAcp: true,
      canDelegate: true,
    };
  }
  return {
    state: 'waiting_approval' as const,
    badge: `已安装 · ${version}`,
    detail: '当前版本未启用 acp 子命令，可使用 agy -p 整机子代理外包。',
    canAcp: false,
    canDelegate: true,
  };
}

export function agyConfirmText(mode: AgyMode, repo: string, branch: string, prompt: string) {
  const preview = prompt.trim().slice(0, 140) || '（按当前上下文运行）';
  if (mode === 'acp') {
    return {
      action: '启动 agy acp 轻外壳（Worktree）',
      target: repo,
      scope: `${branch} · 原版 agy acp 托管在独立 Orca Worktree，不注入系统提示词或回环代理。\n指令：${preview}`,
    };
  }
  return {
    action: '外包 agy -p 整机子代理',
    target: repo,
    scope: `在已校验公开目录运行原版 agy -p 独立子代理（超 2 KiB 自动落盘本地 recall）。\n指令：${preview}`,
  };
}

export interface RawRecallSlice {
  id: string;
  kind: string;
  work_id?: string | null;
  summary?: string;
  content: string;
  offset: number;
  limit: number;
  byte_len?: number;
  total_bytes?: number;
  returned_bytes?: number;
  truncated?: boolean;
  has_more?: boolean;
  next_offset?: number | null;
  sha256: string;
  created_at?: number;
}

export interface NormalizedRecallSlice {
  id: string;
  kind: string;
  work_id: string | null;
  summary: string;
  content: string;
  offset: number;
  limit: number;
  totalBytes: number;
  returnedBytes: number;
  hasMore: boolean;
  nextOffset: number | null;
  sha256: string;
}

export function normalizeRecallSlice(raw: RawRecallSlice): NormalizedRecallSlice {
  const offset = Number.isFinite(raw.offset) && raw.offset >= 0 ? Math.floor(raw.offset) : 0;
  const limit = Number.isFinite(raw.limit) && raw.limit > 0 ? Math.floor(raw.limit) : 16384;
  const content = typeof raw.content === 'string' ? raw.content : '';
  const returnedBytes = typeof raw.returned_bytes === 'number' && Number.isFinite(raw.returned_bytes)
    ? Math.max(0, Math.floor(raw.returned_bytes))
    : utf8Bytes(content);
  const end = offset + returnedBytes;
  const total = raw.byte_len ?? raw.total_bytes;
  const reportedTotal = typeof total === 'number' && Number.isFinite(total) ? Math.max(0, Math.floor(total)) : null;
  const hint = raw.next_offset;
  const validHint = typeof hint === 'number' && Number.isSafeInteger(hint) && hint > offset &&
    (reportedTotal === null || hint < reportedTotal);
  const hasMore = raw.has_more ?? raw.truncated ?? (validHint || (reportedTotal !== null && end < reportedTotal));
  const nextOffset = hasMore
    ? validHint ? hint : end > offset && (reportedTotal === null || end < reportedTotal) ? end : null
    : null;
  const totalBytes = reportedTotal ?? Math.max(end, nextOffset ?? 0);
  return {
    id: raw.id,
    kind: raw.kind,
    work_id: raw.work_id ?? null,
    summary: raw.summary ?? '',
    content,
    offset,
    limit,
    totalBytes,
    returnedBytes,
    hasMore: nextOffset !== null,
    nextOffset,
    sha256: raw.sha256,
  };
}

export function recallTextParts(content: string, query: string) {
  const word = query.trim();
  if (!word || word.length > 120) return [{ text: content, match: false }];
  // shortcut: highlight only the first supported IPC page, keep an oversized suffix as one plain text node.
  const page = content.slice(0,16384);
  const pattern = new RegExp(word.replace(/[.*+?^{}$()|[\]\\]/g, '\\$&'), 'giu');
  const parts: { text: string; match: boolean }[] = [];
  let offset = 0;
  for (const found of page.matchAll(pattern)) {
    if (found.index > offset) parts.push({ text: content.slice(offset, found.index), match: false });
    parts.push({ text: found[0], match: true });
    offset = found.index + found[0].length;
  }
  if (offset < content.length) parts.push({ text: content.slice(offset), match: false });
  return parts;
}

export function formatRecallMeta(loadedBytes: number, totalBytes: number, sha256: string, hasMore: boolean) {
  const shortSha = sha256 ? sha256.slice(0, 12) : '—';
  return `已召回 ${loadedBytes} / ${totalBytes} B${hasMore ? ' · 可继续加载' : ' · 已读完'} · SHA-256 ${shortSha}`;
}

export interface DiffExplainFile {
  path: string;
  insertions: number;
  deletions: number;
}

export interface DiffExplain {
  source: 'karpo' | 'local_fallback' | string;
  risk_level: 'low' | 'medium' | 'high' | string;
  change_kind: string;
  review_focus: string;
  summary: string;
  risks: string[];
  files: number;
  insertions: number;
  deletions: number;
  file_list: DiffExplainFile[];
}

const CHANGE_KIND_ZH: Record<string, string> = {
  feature: '功能新增',
  fix: '缺陷修复',
  refactor: '结构重构',
  config: '配置/文档变更',
  security: '安全/门卫加固',
};

const REVIEW_FOCUS_ZH: Record<string, string> = {
  tests: '单测覆盖与回归验证',
  boundaries: '信任边界与输入权限校验',
  state: '状态机流转与并发一致性',
  deps: '配置、依赖与发布约束',
};

export function formatDiffExplain(explain: DiffExplain) {
  const sourceLabel = explain.source === 'karpo' ? 'Karpo 4B' : '离线摘要';
  const risk = explain.risk_level === 'high'
    ? { state: 'failed' as const, label: '高风险' }
    : explain.risk_level === 'medium'
      ? { state: 'waiting_approval' as const, label: '中风险' }
      : explain.risk_level === 'low' ? { state: 'passed' as const, label: '低风险' }
        : { state: 'idle' as const, label: '风险未知' };
  const changeKind = Object.hasOwn(CHANGE_KIND_ZH,explain.change_kind) ? CHANGE_KIND_ZH[explain.change_kind] : explain.change_kind || '代码变更';
  const reviewFocus = Object.hasOwn(REVIEW_FOCUS_ZH,explain.review_focus) ? REVIEW_FOCUS_ZH[explain.review_focus] : explain.review_focus || '核对主要变更与测试';
  const statText = `${explain.files} 个文件 · +${explain.insertions} / -${explain.deletions}`;
  return {
    sourceLabel,
    sourceState: explain.source === 'karpo' ? 'running' as const : 'idle' as const,
    riskState: risk.state,
    riskLabel: risk.label,
    changeKind,
    reviewFocus,
    statText,
    summary: explain.summary?.trim() || (explain.files === 0 ? '当前无未提交改动。' : '没有返回改动摘要。'),
    risks: (explain.risks ?? []).filter((item) => typeof item === 'string' && item.trim().length > 0),
    files: (explain.file_list ?? []).slice(0, 12),
  };
}

export interface ToolSummaryCard {
  terminal_id: number | null;
  files_changed: number;
  insertions: number;
  deletions: number;
  last_command: string | null;
  test_status: 'idle' | 'running' | 'passed' | 'failed' | string;
  highlights: string[];
}

export function formatToolSummary(card: ToolSummaryCard | null) {
  const status = card?.test_status === 'running'
    ? { state: 'running' as const, label: '测试运行中' }
    : card?.test_status === 'passed'
      ? { state: 'passed' as const, label: '测试通过' }
      : card?.test_status === 'failed'
        ? { state: 'failed' as const, label: '测试未通过' }
        : { state: 'idle' as const, label: '暂无测试结果' };
  return {
    statText: card ? `${card.files_changed} 文件 · +${card.insertions} / -${card.deletions}` : '0 文件 · +0 / -0',
    commandText: card?.last_command?.trim() || '暂无最近构建/测试命令',
    statusState: status.state,
    statusLabel: status.label,
    highlights: (card?.highlights ?? []).map((item) => item.trim()).filter(Boolean).slice(0, 3),
  };
}

export function filterAuditEvents(events: readonly AuditEvent[], verdict: string, query: string) {
  const words = query.toLowerCase().trim().split(/\s+/).filter(Boolean);
  return events.filter((item) => {
    if (verdict && item.verdict !== verdict) return false;
    if (!words.length) return true;
    const searchable = [
      item.work_id, item.actor, item.surface, auditSurfaceLabel(item.surface), item.action, item.target,
      item.verdict, auditVerdictInfo(item.verdict).label, item.verdict === 'confirm' ? '需确认' : '',
      item.detail, ...(item.risk_flags ?? []),
    ].join(' ').toLowerCase();
    return words.every((word) => searchable.includes(word));
  });
}

export interface AuditEvent {
  id?: number;
  ts: number;
  work_id?: string | null;
  project_id?: string;
  actor?: string;
  surface: string;
  action: string;
  target: string;
  risk_flags: string[];
  verdict: 'allow' | 'confirm' | 'block' | string;
  detail: string;
}

const SURFACE_LABELS: Record<string, string> = {
  mcp: 'MCP',
  git_gate: 'Git 门卫',
  clean: '本机清理',
  handover: '交接审批',
  help: '帮忙金卡',
  pod: '项目舱',
  agy: 'agy 外包',
};

export function auditSurfaceLabel(surface: string) {
  return Object.hasOwn(SURFACE_LABELS,surface) ? SURFACE_LABELS[surface] : surface || '未知入口';
}

export function auditVerdictInfo(verdict: string) {
  if (verdict === 'block') return { state: 'failed' as const, label: '阻断 block' };
  if (verdict === 'confirm') return { state: 'waiting_approval' as const, label: '待确认 confirm' };
  return verdict === 'allow' ? { state:'passed' as const,label:'放行 allow' } : { state:'idle' as const,label:'未知状态' };
}

export function formatAuditTime(ts: number) {
  if (!Number.isFinite(ts) || ts <= 0) return '—';
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) return '—';
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

export function formatCleanConfirm(
  targets: ReadonlyArray<{ path: string; blake2b: string }>,
  guardWarnings?: readonly string[],
  requiresGuardConfirm?: boolean,
) {
  const warnings = (guardWarnings ?? []).map((item) => item.trim()).filter(Boolean);
  const needsConfirm = Boolean(requiresGuardConfirm);
  const targetText = targets.map(({ path, blake2b }) => `${path}\nBLAKE2b ${blake2b}`).join('\n\n');
  if (!needsConfirm && warnings.length === 0) {
    return {
      action: '同盘搬移，可恢复',
      target: targetText,
      scope: '挪入授权目录内的 _dup_待删除 并生成清单',
      confirmGuard: false,
    };
  }
  const warningBlock = warnings.length
    ? `多步门卫预警：\n${warnings.map((item) => `• ${item}`).join('\n')}\n\n`
    : '多步门卫要求人工二次确认。\n\n';
  return {
    action: needsConfirm ? '高风险确认 · 同盘搬移' : '同盘搬移，可恢复',
    target: targetText,
    scope: `${warningBlock}挪入授权目录内的 _dup_待删除 并生成清单（确认后将附带门卫二次确认标记）`,
    confirmGuard: needsConfirm,
  };
}
