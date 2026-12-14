// Adapted from Trizano by 1molchuan (with author permission).
// Zero-dependency interactive review session controller composing `./hunks.ts` and `./diff-patch.ts`:
// monotonic `rev` ordering, `-w` ignore-whitespace guard, 256 KiB / 50-hunk degradation gate,
// and rename/copy dual-path unstage planning.

import {
  acceptHunk,
  canStageHunk,
  rejectHunk,
  type HunkChange,
} from './hunks.ts';
import {
  hunkPatch,
  reviewDiffFile,
  unstagePathsFor,
  type DiffFile,
  type DiffHunk,
  type FileChangeKind,
  type ReviewFileContent,
  type ReviewFileInput,
} from './diff-patch.ts';

/** Maximum UTF-8 byte length for interactive per-hunk review (256 KiB). */
export const MAX_INTERACTIVE_DIFF_BYTES = 262_144;
/** Maximum hunk count allowed before degrading out of interactive per-hunk review. */
export const MAX_INTERACTIVE_HUNKS = 50;

export type ReviewMode = 'interactive' | 'degraded';
export type HunkActionKind = 'accept' | 'reject' | 'stage';

export interface ReviewRejectReceiptPayload {
  readonly originalPath: string;
  readonly action: string;
  readonly previousDiskSha256?: string;
  readonly backupPath?: string | null;
  readonly restoredBaseSha256?: string;
}

export interface ReviewSummaryPayload {
  readonly workspace: string;
  readonly rev: number;
  readonly availability: 'available' | 'too_large';
  readonly files: readonly ReviewFileInput[];
  readonly headDrifted: boolean;
  readonly rejectReceipts?: readonly ReviewRejectReceiptPayload[];
}

export interface ReviewFileDetailPayload extends ReviewFileContent {
  readonly baseSha256: string;
  readonly sha256: string;
}

export interface SetReviewBasePayload {
  readonly review: ReviewSummaryPayload;
  readonly baseSha256: string;
}

export interface WriteFilePayload {
  readonly sha256: string;
  readonly baselineAdvanced: boolean;
}

export interface ReviewTransport {
  getReview(): Promise<ReviewSummaryPayload>;
  getReviewFile(path: string): Promise<ReviewFileDetailPayload>;
  setReviewBase(path: string, baseText: string, expectedBaseSha: string): Promise<SetReviewBasePayload>;
  writeFile(path: string, text: string, expectedSha: string): Promise<WriteFilePayload>;
  stageHunkPatch?(patch: string): Promise<void>;
  unstagePaths?(paths: readonly string[]): Promise<ReviewSummaryPayload | void>;
}

export interface UnstagePathTarget {
  readonly path: string;
  readonly fromPath?: string;
  readonly change?: FileChangeKind | 'copied';
}

export interface ReviewModeEvaluation {
  readonly mode: ReviewMode;
  readonly reason: string | null;
  readonly byteLength: number;
  readonly hunkCount: number;
}

export interface HunkGuardResult {
  readonly allowed: boolean;
  readonly reason: string | null;
}

export interface HunkActionResult {
  readonly ok: boolean;
  readonly reason: string | null;
  readonly remainingHunks?: number;
  readonly rev?: number;
}

export interface ReviewSessionState {
  readonly rev: number;
  readonly summary: ReviewSummaryPayload | null;
  readonly activePath: string | null;
  readonly pendingPath: string | null;
  readonly loadingFile: boolean;
  readonly busyAction: HunkActionKind | null;
  readonly lastError: string | null;
  readonly activeDetail: ReviewFileDetailPayload | null;
  readonly activeDiff: DiffFile | null;
  readonly selectedHunkIndex: number;
  readonly mode: ReviewMode;
  readonly degradedReason: string | null;
  readonly ignoreWhitespace: boolean;
  readonly disposed: boolean;
}

export type ReviewSessionListener = (state: Readonly<ReviewSessionState>) => void;

function errorText(cause: unknown): string {
  if (cause instanceof Error) return cause.message || cause.name;
  return String(cause);
}

function validSummary(summary: ReviewSummaryPayload): boolean {
  return !!summary && typeof summary.workspace === 'string'
    && Number.isSafeInteger(summary.rev) && summary.rev >= 0
    && (summary.availability === 'available' || summary.availability === 'too_large')
    && Array.isArray(summary.files) && summary.files.every(file => file && typeof file.path === 'string'
      && ['add', 'update', 'delete'].includes(file.kind)
      && Number.isSafeInteger(file.added) && Number.isSafeInteger(file.removed)
      && typeof file.binary === 'boolean');
}

function clampHunkIndex(index: number, hunkCount: number): number {
  if (hunkCount <= 0) return 0;
  return Math.max(0, Math.min(hunkCount - 1, Math.floor(index)));
}

const UTF8_ENCODER = new TextEncoder();

/** Computes exact UTF-8 byte length (properly accounting for multi-byte CJK/emoji characters). */
export function utf8ByteLength(text: string): number {
  return UTF8_ENCODER.encode(text).byteLength;
}

/**
 * Evaluates whether a review file stays in interactive per-hunk mode or degrades:
 * degrades when binary, truncated, UTF-8 byte length > 256 KiB (262_144), or hunk count > 50.
 */
export function evaluateReviewMode(opts: {
  readonly baseText: string;
  readonly text: string;
  readonly hunkCount: number;
  readonly binary?: boolean;
  readonly truncated?: boolean;
}): ReviewModeEvaluation {
  const byteLength = Math.max(utf8ByteLength(opts.baseText), utf8ByteLength(opts.text));
  if (opts.binary) {
    return {
      mode: 'degraded',
      reason: '二进制文件不支持按 hunk 交互审阅',
      byteLength,
      hunkCount: opts.hunkCount,
    };
  }
  if (opts.truncated) {
    return {
      mode: 'degraded',
      reason: '文件已被截断，不支持按 hunk 交互审阅',
      byteLength,
      hunkCount: opts.hunkCount,
    };
  }
  if (byteLength > MAX_INTERACTIVE_DIFF_BYTES) {
    return {
      mode: 'degraded',
      reason: `文件超过 256 KiB 交互上限（${byteLength} bytes），已自动降级`,
      byteLength,
      hunkCount: opts.hunkCount,
    };
  }
  if (opts.hunkCount > MAX_INTERACTIVE_HUNKS) {
    return {
      mode: 'degraded',
      reason: `变更块数量超过 ${MAX_INTERACTIVE_HUNKS} 上限（${opts.hunkCount} 个），已自动降级`,
      byteLength,
      hunkCount: opts.hunkCount,
    };
  }
  return {
    mode: 'interactive',
    reason: null,
    byteLength,
    hunkCount: opts.hunkCount,
  };
}

/**
 * Plans deduplicated unstage paths for a file, returning `[oldPath, newPath]` for renames/copies
 * so neither side is left dangling in the git index.
 */
export function planUnstagePaths(target: UnstagePathTarget): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  const push = (raw: string | undefined) => {
    const clean = raw?.trim();
    if (!clean || seen.has(clean)) return;
    seen.add(clean);
    out.push(clean);
  };
  if (target.change === 'renamed' && target.fromPath) {
    for (const p of unstagePathsFor({ path: target.path, fromPath: target.fromPath, change: 'renamed' })) {
      push(p);
    }
    return out;
  }
  if ((target.change === 'copied' || target.fromPath) && target.fromPath) {
    push(target.fromPath);
  }
  push(target.path);
  return out;
}

/** Plans deduplicated unstage paths across a batch of files while preserving encounter order. */
export function planBatchUnstagePaths(targets: readonly UnstagePathTarget[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const target of targets) {
    for (const p of planUnstagePaths(target)) {
      if (!seen.has(p)) {
        seen.add(p);
        out.push(p);
      }
    }
  }
  return out;
}

/** Converts a parsed/computed `DiffHunk` into a 1-based `HunkChange` compatible with `./hunks.ts`. */
export function hunkToChange(hunk: DiffHunk): HunkChange | null {
  const firstIdx = hunk.lines.findIndex((l) => l.kind !== 'ctx');
  if (firstIdx < 0) return null;
  let lastIdx = firstIdx;
  for (let i = hunk.lines.length - 1; i >= firstIdx; i--) {
    if (hunk.lines[i]!.kind !== 'ctx') {
      lastIdx = i;
      break;
    }
  }

  let origStart = 0;
  let origEnd = 0;
  let modStart = 0;
  let modEnd = 0;
  for (let i = firstIdx; i <= lastIdx; i++) {
    const line = hunk.lines[i]!;
    if (line.old !== undefined) {
      if (origStart === 0) origStart = line.old;
      origEnd = line.old;
    }
    if (line.new !== undefined) {
      if (modStart === 0) modStart = line.new;
      modEnd = line.new;
    }
  }

  if (origEnd === 0) {
    let anchor = 0;
    for (let i = firstIdx - 1; i >= 0; i--) {
      if (hunk.lines[i]!.old !== undefined) {
        anchor = hunk.lines[i]!.old!;
        break;
      }
    }
    if (anchor === 0) {
      for (let i = lastIdx + 1; i < hunk.lines.length; i++) {
        if (hunk.lines[i]!.old !== undefined) {
          anchor = Math.max(0, hunk.lines[i]!.old! - 1);
          break;
        }
      }
    }
    origStart = anchor;
  }

  if (modEnd === 0) {
    let anchor = 0;
    for (let i = firstIdx - 1; i >= 0; i--) {
      if (hunk.lines[i]!.new !== undefined) {
        anchor = hunk.lines[i]!.new!;
        break;
      }
    }
    if (anchor === 0) {
      for (let i = lastIdx + 1; i < hunk.lines.length; i++) {
        if (hunk.lines[i]!.new !== undefined) {
          anchor = Math.max(0, hunk.lines[i]!.new! - 1);
          break;
        }
      }
    }
    modStart = anchor;
  }

  return {
    originalStartLineNumber: origStart,
    originalEndLineNumber: origEnd,
    modifiedStartLineNumber: modStart,
    modifiedEndLineNumber: modEnd,
  };
}

/**
 * Zero-dependency review session controller bridging `ReviewTransport` with `./hunks.ts` and `./diff-patch.ts`.
 */
export class ReviewSessionController {
  private readonly transport: ReviewTransport;
  private readonly listeners = new Set<ReviewSessionListener>();
  private summarySeq = 0;
  private fileSeq = 0;

  private state: ReviewSessionState = {
    rev: 0,
    summary: null,
    activePath: null,
    pendingPath: null,
    loadingFile: false,
    busyAction: null,
    lastError: null,
    activeDetail: null,
    activeDiff: null,
    selectedHunkIndex: 0,
    mode: 'interactive',
    degradedReason: null,
    ignoreWhitespace: false,
    disposed: false,
  };

  constructor(transport: ReviewTransport, opts: { ignoreWhitespace?: boolean } = {}) {
    this.transport = transport;
    if (opts.ignoreWhitespace) {
      this.state = { ...this.state, ignoreWhitespace: true };
    }
  }

  snapshot(): Readonly<ReviewSessionState> {
    return { ...this.state };
  }

  subscribe(listener: ReviewSessionListener): () => void {
    if (this.state.disposed) return () => undefined;
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private update(patch: Partial<ReviewSessionState>): void {
    this.state = { ...this.state, ...patch };
    const snap = this.snapshot();
    for (const listener of this.listeners) {
      listener(snap);
    }
  }

  /** Toggles `-w` (ignoreWhitespace); when enabled, per-hunk accept/reject/stage are all blocked. */
  setIgnoreWhitespace(enabled: boolean): void {
    if (this.state.disposed) return;
    this.update({ ignoreWhitespace: enabled });
  }

  /**
   * Applies an incoming `ReviewSummaryPayload` only if its `rev` is monotonically `>=` current `rev`.
   * Returns `false` when a stale out-of-order summary is discarded.
   */
  applySummary(summary: ReviewSummaryPayload): boolean {
    if (this.state.disposed) return false;
    if (!validSummary(summary) || summary.rev < this.state.rev) return false;
    this.update({ rev: summary.rev, summary });
    return true;
  }

  /** Selects a specific hunk index within the active baseline diff (clamped to valid bounds). */
  selectHunk(index: number): number {
    if (this.state.disposed) return this.state.selectedHunkIndex;
    const count = this.state.activeDiff?.hunks.length ?? 0;
    const next = clampHunkIndex(index, count);
    if (next !== this.state.selectedHunkIndex) {
      this.update({ selectedHunkIndex: next });
    }
    return next;
  }

  /** Steps the selected hunk index forward (+1) or backward (-1), wrapping across available hunks. */
  stepHunk(delta: number): number {
    if (this.state.disposed) return this.state.selectedHunkIndex;
    const count = this.state.activeDiff?.hunks.length ?? 0;
    if (count <= 0) {
      if (this.state.selectedHunkIndex !== 0) this.update({ selectedHunkIndex: 0 });
      return 0;
    }
    const next = ((this.state.selectedHunkIndex + delta) % count + count) % count;
    this.update({ selectedHunkIndex: next });
    return next;
  }

  /** Fetches the latest review summary; discards responses older than current `rev` or superseded calls. */
  async refreshSummary(): Promise<boolean> {
    if (this.state.disposed) return false;
    const seq = ++this.summarySeq;
    try {
      const summary = await this.transport.getReview();
      if (this.state.disposed || seq !== this.summarySeq) {
        return false;
      }
      if (!validSummary(summary)) throw new Error('差异审阅暂不可用');
      if (summary.rev < this.state.rev) return false;
      this.update({ rev: summary.rev, summary, lastError: null });
      return true;
    } catch (cause: unknown) {
      if (!this.state.disposed && seq === this.summarySeq) {
        ++this.fileSeq;
        this.update({
          summary: null, activePath: null, pendingPath: null, loadingFile: false,
          activeDetail: null, activeDiff: null, lastError: errorText(cause),
        });
      }
      return false;
    }
  }

  private findFileInput(path: string, detail: ReviewFileDetailPayload): ReviewFileInput {
    const existing = this.state.summary?.files.find((f) => f.path === path);
    if (existing) return existing;
    const kind: ReviewFileInput['kind'] = !detail.baseExists
      ? 'add'
      : !detail.exists
        ? 'delete'
        : 'update';
    return { path, kind, added: 0, removed: 0, binary: detail.binary };
  }

  /**
   * Opens a file for review: immediately locks writes while loading so actions cannot target
   * the previous file or invalidate the in-flight switch, then computes its Myers diff and mode.
   */
  async openFile(path: string): Promise<boolean> {
    if (this.state.disposed) return false;
    const seq = ++this.fileSeq;
    this.update({
      activePath: null,
      pendingPath: path,
      loadingFile: true,
      activeDetail: null,
      activeDiff: null,
      selectedHunkIndex: 0,
      lastError: null,
    });
    try {
      const detail = await this.transport.getReviewFile(path);
      if (this.state.disposed || seq !== this.fileSeq) {
        return false;
      }
      if (!detail || [detail.baseText, detail.text, detail.baseSha256, detail.sha256]
        .some(value => typeof value !== 'string')
        || [detail.baseExists, detail.exists, detail.binary, detail.truncated]
          .some(value => typeof value !== 'boolean')) throw new Error('差异审阅文件数据缺失');
      const fileInput = this.findFileInput(path, detail);
      const diff = reviewDiffFile(fileInput, detail);
      const evaluation = evaluateReviewMode({
        baseText: detail.baseText,
        text: detail.text,
        hunkCount: diff.hunks.length,
        binary: detail.binary,
        truncated: detail.truncated,
      });
      this.update({
        activePath: path,
        pendingPath: null,
        loadingFile: false,
        lastError: null,
        activeDetail: detail,
        activeDiff: diff,
        selectedHunkIndex: 0,
        mode: evaluation.mode,
        degradedReason: evaluation.reason,
      });
      return true;
    } catch (cause: unknown) {
      if (!this.state.disposed && seq === this.fileSeq) {
        this.update({
          pendingPath: null,
          loadingFile: false,
          lastError: errorText(cause),
        });
      }
      return false;
    }
  }

  /** Checks whether a per-hunk action (`accept` / `reject` / `stage`) is allowed in the current state. */
  checkHunkAction(action: HunkActionKind): HunkGuardResult {
    if (this.state.disposed) {
      return { allowed: false, reason: '审阅会话已关闭' };
    }
    if (this.state.loadingFile) {
      return { allowed: false, reason: '正在切换并加载文件详情，请稍候' };
    }
    if (this.state.busyAction !== null) {
      return { allowed: false, reason: '已有审阅写入操作正在执行，请稍候' };
    }
    if (this.state.ignoreWhitespace) {
      return {
        allowed: false,
        reason: '已开启忽略空白（-w），按 hunk 接受/拒绝/暂存已禁用，请先关闭 -w',
      };
    }
    if (!this.state.activePath || !this.state.activeDetail || !this.state.activeDiff) {
      return { allowed: false, reason: '尚未打开待审阅文件' };
    }
    if (this.state.mode === 'degraded') {
      return {
        allowed: false,
        reason: this.state.degradedReason ?? '已进入降级模式，按 hunk 操作已禁用',
      };
    }
    if (
      action === 'stage'
      && !canStageHunk({
        ignoreWhitespace: this.state.ignoreWhitespace,
        binary: this.state.activeDetail.binary,
        truncated: this.state.activeDetail.truncated,
      })
    ) {
      return { allowed: false, reason: '当前文件不支持按 hunk 暂存' };
    }
    return { allowed: true, reason: null };
  }

  /** Accepts one hunk (defaults to `selectedHunkIndex`), bound to `(path, fileSeq, rev)` with re-entrancy lock. */
  async acceptHunkAt(hunkIndex = this.state.selectedHunkIndex): Promise<HunkActionResult> {
    const guard = this.checkHunkAction('accept');
    if (!guard.allowed) return { ok: false, reason: guard.reason };

    const path = this.state.activePath!;
    const detail = this.state.activeDetail!;
    const diff = this.state.activeDiff!;
    const boundSeq = this.fileSeq;
    const boundRev = this.state.rev;
    const hunk = diff.hunks[hunkIndex];
    if (!hunk) return { ok: false, reason: `无效的 hunk 索引: ${hunkIndex}` };

    const change = hunkToChange(hunk);
    if (!change) return { ok: false, reason: '当前 hunk 不含变更行' };

    const nextBaseText = !detail.baseExists && detail.exists && diff.hunks.length === 1
      ? detail.text
      : acceptHunk(detail.baseText, detail.text, change);

    this.update({ busyAction: 'accept', lastError: null });
    try {
      const res = await this.transport.setReviewBase(path, nextBaseText, detail.baseSha256);
      const stale =
        this.state.disposed
        || boundSeq !== this.fileSeq
        || this.state.activePath !== path
        || res.review.rev < boundRev
        || res.review.rev < this.state.rev;
      if (stale) {
        if (!this.state.disposed && this.state.busyAction === 'accept') {
          this.update({ busyAction: null });
        }
        return { ok: false, reason: '审阅状态已过期，忽略本次响应' };
      }

      const nextDetail: ReviewFileDetailPayload = {
        ...detail,
        baseExists: true,
        baseText: nextBaseText,
        baseSha256: res.baseSha256,
      };
      const fileInput = res.review.files.find((f) => f.path === path) ?? this.findFileInput(path, nextDetail);
      const nextDiff = reviewDiffFile(fileInput, nextDetail);
      const evaluation = evaluateReviewMode({
        baseText: nextDetail.baseText,
        text: nextDetail.text,
        hunkCount: nextDiff.hunks.length,
        binary: nextDetail.binary,
        truncated: nextDetail.truncated,
      });
      this.update({
        rev: res.review.rev,
        summary: res.review,
        busyAction: null,
        lastError: null,
        activeDetail: nextDetail,
        activeDiff: nextDiff,
        selectedHunkIndex: clampHunkIndex(hunkIndex, nextDiff.hunks.length),
        mode: evaluation.mode,
        degradedReason: evaluation.reason,
      });
      return { ok: true, reason: null, remainingHunks: nextDiff.hunks.length, rev: res.review.rev };
    } catch (cause: unknown) {
      const reason = errorText(cause);
      if (!this.state.disposed) {
        this.update({ busyAction: null, lastError: reason });
      }
      return { ok: false, reason };
    }
  }

  /** Rejects one hunk (defaults to `selectedHunkIndex`), bound to `(path, fileSeq, rev)` with re-entrancy lock. */
  async rejectHunkAt(hunkIndex = this.state.selectedHunkIndex): Promise<HunkActionResult> {
    const guard = this.checkHunkAction('reject');
    if (!guard.allowed) return { ok: false, reason: guard.reason };

    const path = this.state.activePath!;
    const detail = this.state.activeDetail!;
    const diff = this.state.activeDiff!;
    const boundSeq = this.fileSeq;
    const boundRev = this.state.rev;
    const hunk = diff.hunks[hunkIndex];
    if (!hunk) return { ok: false, reason: `无效的 hunk 索引: ${hunkIndex}` };

    const change = hunkToChange(hunk);
    if (!change) return { ok: false, reason: '当前 hunk 不含变更行' };

    const nextText = detail.baseExists && !detail.exists && diff.hunks.length === 1
      ? detail.baseText
      : rejectHunk(detail.baseText, detail.text, change);

    this.update({ busyAction: 'reject', lastError: null });
    try {
      const res = await this.transport.writeFile(path, nextText, detail.sha256);
      const stale =
        this.state.disposed
        || boundSeq !== this.fileSeq
        || this.state.activePath !== path
        || this.state.rev < boundRev;
      if (stale) {
        if (!this.state.disposed && this.state.busyAction === 'reject') {
          this.update({ busyAction: null });
        }
        return { ok: false, reason: '审阅状态已过期，忽略本次响应' };
      }

      const nextDetail: ReviewFileDetailPayload = {
        ...detail,
        exists: true,
        text: nextText,
        sha256: res.sha256,
      };
      const fileInput = this.findFileInput(path, nextDetail);
      const nextDiff = reviewDiffFile(fileInput, nextDetail);
      const evaluation = evaluateReviewMode({
        baseText: nextDetail.baseText,
        text: nextDetail.text,
        hunkCount: nextDiff.hunks.length,
        binary: nextDetail.binary,
        truncated: nextDetail.truncated,
      });
      this.update({
        busyAction: null,
        lastError: null,
        activeDetail: nextDetail,
        activeDiff: nextDiff,
        selectedHunkIndex: clampHunkIndex(hunkIndex, nextDiff.hunks.length),
        mode: evaluation.mode,
        degradedReason: evaluation.reason,
      });
      return { ok: true, reason: null, remainingHunks: nextDiff.hunks.length, rev: this.state.rev };
    } catch (cause: unknown) {
      const reason = errorText(cause);
      if (!this.state.disposed) {
        this.update({ busyAction: null, lastError: reason });
      }
      return { ok: false, reason };
    }
  }

  /** Builds and stages a single-hunk unified patch (blocked under `-w`, loading, busy, or degraded mode). */
  async stageHunkAt(hunkIndex = this.state.selectedHunkIndex): Promise<HunkActionResult> {
    const guard = this.checkHunkAction('stage');
    if (!guard.allowed) return { ok: false, reason: guard.reason };
    if (!this.transport.stageHunkPatch) {
      return { ok: false, reason: '当前传输层未启用按 hunk 暂存' };
    }
    const path = this.state.activePath!;
    const boundSeq = this.fileSeq;
    const diff = this.state.activeDiff!;
    const hunk = diff.hunks[hunkIndex];
    if (!hunk) return { ok: false, reason: `无效的 hunk 索引: ${hunkIndex}` };
    const header = diff.header || (() => {
      const oldPath = diff.change === 'added' ? '/dev/null' : `a/${diff.fromPath ?? diff.path}`;
      const newPath = diff.change === 'deleted' ? '/dev/null' : `b/${diff.path}`;
      return `diff --git a/${diff.fromPath ?? diff.path} b/${diff.path}\n--- ${oldPath}\n+++ ${newPath}\n`;
    })();
    const patch = hunkPatch({ ...diff, header }, hunk);
    if (!patch) return { ok: false, reason: `无法生成 hunk ${hunkIndex} 补丁` };
    this.update({ busyAction: 'stage', lastError: null });
    try {
      await this.transport.stageHunkPatch(patch);
      if (this.state.disposed || boundSeq !== this.fileSeq || this.state.activePath !== path) {
        if (!this.state.disposed && this.state.busyAction === 'stage') {
          this.update({ busyAction: null });
        }
        return { ok: false, reason: '审阅会话已切换或关闭' };
      }
      this.update({ busyAction: null, lastError: null });
      return { ok: true, reason: null, remainingHunks: diff.hunks.length, rev: this.state.rev };
    } catch (cause: unknown) {
      const reason = errorText(cause);
      if (!this.state.disposed) {
        this.update({ busyAction: null, lastError: reason });
      }
      return { ok: false, reason };
    }
  }

  /** Unstages a file via dedicated index-only transport (sending deduplicated `[oldPath, newPath]` for renames/copies). */
  async unstageFile(target: UnstagePathTarget): Promise<{ ok: boolean; paths: string[]; reason: string | null }> {
    const paths = planUnstagePaths(target);
    if (this.state.disposed) return { ok: false, paths, reason: '审阅会话已关闭' };
    if (!this.transport.unstagePaths) {
      return { ok: false, paths, reason: '当前传输层未启用取消暂存' };
    }
    if (paths.length === 0) return { ok: false, paths, reason: '路径列表为空' };
    try {
      const maybeSummary = await this.transport.unstagePaths(paths);
      if (this.state.disposed) return { ok: false, paths, reason: '审阅会话已关闭' };
      if (maybeSummary && maybeSummary.rev >= this.state.rev) {
        this.update({ rev: maybeSummary.rev, summary: maybeSummary, lastError: null });
      }
      return { ok: true, paths, reason: null };
    } catch (cause: unknown) {
      const reason = errorText(cause);
      if (!this.state.disposed) this.update({ lastError: reason });
      return { ok: false, paths, reason };
    }
  }

  /** Disposes the session controller; all in-flight responses are ignored. */
  dispose(): void {
    if (this.state.disposed) return;
    this.summarySeq += 1;
    this.fileSeq += 1;
    this.state = { ...this.state, loadingFile: false, busyAction: null, disposed: true };
    this.listeners.clear();
  }
}
