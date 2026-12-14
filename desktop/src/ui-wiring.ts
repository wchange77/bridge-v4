// Pure zero-dependency UI wiring helpers & Tauri IPC contract adapters for Wave 3b:
// - Telemetry overview IPC mapping (`telemetry_overview`), natural-language query parser, and view-model builder
// - Review drawer direction guard (`reviewNoteFor`) & hot-handover copy toast (`card_hot_handover`)
// - Baseline diff review status formatter (backend review-base IPC deferred to independent S4)

import {
  CUSTOM_REVIEW_PRESET,
  reviewNoteFor,
  type ReviewNotePicker,
  type ReviewPresetOption,
} from './home-logic.ts';
import {
  buildHeatmapGrid,
  DEFAULT_HEATMAP_DAYS,
  formatCacheMetrics,
  type DailyRollupInput,
  type FormattedCacheMetrics,
  type HeatmapGrid,
} from './heatmap.ts';
import {
  formatCompactInteger,
  formatInteger,
  isValidTimeRange,
  parseTimeInput,
} from './overview-time.ts';
import type { ReviewSessionState } from './review-session.ts';

// ---------- Telemetry Overview IPC Contract (#37 <-> #38) ----------

export type TelemetryPreset = 'today' | '7d' | '30d';

export interface TelemetryOverviewRequest {
  readonly start_ms: number;
  readonly end_ms: number;
  readonly tz_offset_minutes: number;
  readonly year_days: number;
}

export interface TelemetryRangeMetrics {
  readonly total_calls: number;
  readonly completed_calls: number;
  readonly error_calls: number;
  readonly cancelled_calls: number;
  readonly fresh_input_tokens?: number;
  readonly cache_read_tokens?: number;
  readonly cache_write_tokens?: number;
  readonly output_tokens?: number;
  readonly total_tokens?: number;
  readonly total_cost_usd?: number;
  readonly cache_reuse?: number | null;
  readonly cache_read_rate?: number | null;
}

export interface TelemetryDailyRollupItem {
  readonly local_day: string;
  readonly calls: number;
  readonly fresh_input_tokens?: number;
  readonly cache_read_tokens?: number;
  readonly cache_write_tokens?: number;
  readonly output_tokens?: number;
  readonly total_tokens?: number;
  readonly total_cost_usd?: number;
}

export interface TelemetryOverviewResponse {
  readonly degraded: boolean;
  readonly dropped_events: number;
  readonly usage_available?: boolean;
  readonly cost_available?: boolean;
  readonly range?: TelemetryRangeMetrics;
  readonly daily_rollup?: readonly TelemetryDailyRollupItem[];
}

function isCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}

/** Each query validates only the data its panel consumes. */
export async function readTelemetryOverview(
  read: () => Promise<unknown>,
  channel: 'range' | 'year',
): Promise<TelemetryOverviewResponse> {
  try {
    const value = await read() as TelemetryOverviewResponse | null;
    if (value && typeof value.degraded === 'boolean' && isCount(value.dropped_events)) {
      if (channel === 'range') {
        const range = value.range;
        if (range && [range.total_calls, range.completed_calls, range.error_calls, range.cancelled_calls].every(isCount)) {
          return { ...value, daily_rollup: undefined };
        }
      } else if (Array.isArray(value.daily_rollup) && value.daily_rollup.length <= 366
        && value.daily_rollup.every((day) => {
          if (!day || !isCount(day.calls) || typeof day.local_day !== 'string'
            || !/^\d{4}-\d{2}-\d{2}$/.test(day.local_day) || day.local_day < '1970-01-01') return false;
          const date = new Date(day.local_day + 'T00:00:00Z');
          return Number.isFinite(date.getTime()) && date.toISOString().slice(0, 10) === day.local_day;
        })) {
        return { ...value, range: undefined };
      }
    }
  } catch {
    // Rejected optional IPC and malformed payloads use the same local status.
  }
  throw new Error(channel === 'year' ? '年度热力图暂不可用' : '本机调用观测暂不可用');
}

export interface ParsedTimeRangeQuery {
  readonly startMs: number;
  readonly endMs: number;
  readonly label: string;
}

export type TimeQueryResult =
  | ({ readonly ok: true } & ParsedTimeRangeQuery)
  | { readonly ok: false; readonly error: string };

const DAY_MS = 24 * 60 * 60_000;

/** Builds exact `snake_case` IPC args for `invoke('telemetry_overview', ...)`. */
export function buildTelemetryOverviewArgs(
  startMs: number,
  endMs: number,
  tzOffsetMinutes: number,
  yearDays = DEFAULT_HEATMAP_DAYS,
): TelemetryOverviewRequest {
  const clampedDays = Math.max(1, Math.min(366, Math.floor(yearDays)));
  return {
    start_ms: Math.floor(startMs),
    end_ms: Math.floor(endMs),
    tz_offset_minutes: Math.trunc(tzOffsetMinutes),
    year_days: clampedDays,
  };
}

/** Builds decoupled 365-day annual-query IPC args (`start_ms = end_ms - 365d < end_ms`). */
export function buildTelemetryYearArgs(
  endMs: number,
  tzOffsetMinutes: number,
  yearDays = DEFAULT_HEATMAP_DAYS,
): TelemetryOverviewRequest {
  const safeEnd = Math.floor(endMs);
  return buildTelemetryOverviewArgs(safeEnd - DEFAULT_HEATMAP_DAYS * DAY_MS, safeEnd, tzOffsetMinutes, yearDays);
}

/** Computes `[startMs, endMs]` for the built-in quick presets (`today` / `7d` / `30d`). */
export function telemetryPresetRange(preset: TelemetryPreset, now = new Date()): ParsedTimeRangeQuery {
  const endMs = now.getTime();
  if (preset === 'today') {
    const start = new Date(now);
    start.setHours(0, 0, 0, 0);
    const safeEnd = Math.max(endMs, start.getTime() + 1_000);
    return { startMs: start.getTime(), endMs: safeEnd, label: '今天' };
  }
  if (preset === '7d') {
    return { startMs: endMs - 7 * DAY_MS, endMs, label: '近 7 天' };
  }
  return { startMs: endMs - 30 * DAY_MS, endMs, label: '近 30 天' };
}

function isBareCivilDate(raw: string): boolean {
  return /^\d{4}[-/.年]\d{1,2}[-/.月]\d{1,2}日?$/.test(raw.trim());
}

/**
 * Advances a local timestamp to the exact next civil midnight (`00:00:00.000` of the following calendar day),
 * preserving DST transitions (23-hour spring-forward and 25-hour fall-back days).
 */
export function nextLocalMidnightMs(localMs: number): number {
  const d = new Date(localMs);
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1, 0, 0, 0, 0).getTime();
}

/**
 * Parses a natural-language Chinese/English overview time filter query on top of `parseTimeInput`:
 * - Preset phrases (`今天`, `昨天`, `近7天`, `近 30 天`, `24h`, `last 7 days`)
 * - Explicit ranges separated by `~`, `至`, `到`, `..` (e.g. `2026-12-01 ~ 2026-12-07`, `3天前 到 现在`)
 * - Single relative/start timestamp (`2小时前`, `7天前`, `30 mins ago`, `2026-12-05`) -> `[start, now]`
 */
export function parseOverviewTimeQuery(query: string, now = new Date()): TimeQueryResult {
  const trimmed = query.trim();
  if (!trimmed) {
    return { ok: false, error: '请输入时间范围，例如「近7天」「昨天」「2026-12-01 ~ 2026-12-07」' };
  }
  const lower = trimmed.toLowerCase();
  const nowMs = now.getTime();

  if (lower === '今天' || lower === 'today') {
    return { ok: true, ...telemetryPresetRange('today', now) };
  }
  if (lower === '昨天' || lower === 'yesterday') {
    const start = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1, 0, 0, 0, 0);
    const end = new Date(now.getFullYear(), now.getMonth(), now.getDate(), 0, 0, 0, 0);
    return { ok: true, startMs: start.getTime(), endMs: end.getTime(), label: '昨天' };
  }

  const recent = lower.match(/^(?:最近|近|last\s+)?(\d+(?:\.\d+)?)\s*(分钟|分|mins?|minutes?|小时|hours?|h|天|days?|d|周|weeks?|w)$/);
  if (recent) {
    const qty = Number(recent[1]);
    const unit = recent[2]!;
    if (!Number.isFinite(qty) || qty <= 0) {
      return { ok: false, error: '时间跨度必须大于 0' };
    }
    const mult = unit.startsWith('分') || unit.startsWith('min')
      ? 60_000
      : unit.startsWith('小时') || unit.startsWith('hour') || unit === 'h'
        ? 60 * 60_000
        : unit.startsWith('周') || unit.startsWith('week') || unit === 'w'
          ? 7 * DAY_MS
          : DAY_MS;
    const span = Math.round(qty * mult);
    return { ok: true, startMs: nowMs - span, endMs: nowMs, label: trimmed };
  }

  const rangeParts = trimmed.split(/\s*(?:~|至|到|\.\.)\s*/);
  if (rangeParts.length === 2 && rangeParts[0] && rangeParts[1]) {
    const startMs = parseTimeInput(rangeParts[0], now);
    let endMs = parseTimeInput(rangeParts[1], now);
    if (startMs === null || endMs === null) {
      return { ok: false, error: `无法识别时间范围「${trimmed}」，请检查日期是否合法` };
    }
    if (isBareCivilDate(rangeParts[1])) {
      endMs = nextLocalMidnightMs(endMs);
    }
    if (!isValidTimeRange(startMs, endMs)) {
      return { ok: false, error: '开始时间必须早于结束时间' };
    }
    return { ok: true, startMs, endMs, label: trimmed };
  }

  const singleStart = parseTimeInput(trimmed, now);
  if (singleStart === null) {
    return { ok: false, error: `无法识别时间「${trimmed}」，请使用如「近7天」「3小时前」「2026-12-01 ~ 2026-12-07」` };
  }
  if (!isValidTimeRange(singleStart, nowMs)) {
    return { ok: false, error: '起始时间不能晚于当前时间' };
  }
  return { ok: true, startMs: singleStart, endMs: nowMs, label: trimmed };
}

/** Maps backend `telemetry_overview.daily_rollup` rows directly to `DailyRollupInput[]` for `buildHeatmapGrid`. */
export function mapDailyRollupInputs(
  response: TelemetryOverviewResponse | null,
): DailyRollupInput[] {
  if (!response || !Array.isArray(response.daily_rollup)) return [];
  return response.daily_rollup.map((row) => ({
    localDay: row.local_day,
    calls: row.calls,
    tokens: row.total_tokens,
    freshInputTokens: row.fresh_input_tokens,
    cacheReadTokens: row.cache_read_tokens,
    cacheWriteTokens: row.cache_write_tokens,
    outputTokens: row.output_tokens,
  }));
}

export interface TelemetryViewSources {
  readonly range: TelemetryOverviewResponse | null;
  readonly year: TelemetryOverviewResponse | null;
}

export interface TelemetryViewOptions {
  readonly native: boolean;
  readonly rangeLoading: boolean;
  readonly rangeError: string | null;
  readonly yearLoading?: boolean;
  readonly yearError?: string | null;
  readonly endMs: number;
  readonly tzOffsetMinutes: number;
  readonly rangeLabel: string;
  /** True only when `sources.range` belongs to the currently requested range query. */
  readonly rangeMatchesQuery?: boolean;
  readonly days?: number;
}

export interface TelemetryViewModel {
  readonly empty: boolean;
  readonly statusText: string;
  readonly tokensText: string;
  readonly callsText: string;
  readonly cacheMetrics: FormattedCacheMetrics;
  readonly costText: string;
  readonly degradedText: string;
  readonly heatmapAvailable: boolean;
  readonly grid: HeatmapGrid;
}

function formatUsd(amount: number): string {
  if (!Number.isFinite(amount) || amount <= 0) return '$0.00';
  if (amount < 0.01) return `$${amount.toFixed(4)}`;
  return `$${amount.toFixed(2)}`;
}

const EMPTY_CACHE_METRICS: FormattedCacheMetrics = {
  cacheReuse: null,
  cacheReadRate: null,
  cacheReuseLabel: '--',
  cacheReadRateLabel: '--',
  totalPromptTokens: 0,
};

/**
 * Builds the view-model for `#home-telemetry-box` with strict separation between
 * range KPI cards (`sources.range`, bound to the active query) and the 365-day heatmap
 * (`sources.year` only). Range errors or in-flight filter switches never fall back to
 * previous range numbers or annual totals.
 */
export function buildTelemetryViewModel(
  sources: TelemetryViewSources,
  opts: TelemetryViewOptions,
): TelemetryViewModel {
  const days = opts.days ?? DEFAULT_HEATMAP_DAYS;
  const heatmapAvailable = opts.native && !opts.yearError && Array.isArray(sources.year?.daily_rollup);
  const year = heatmapAvailable ? sources.year : null;
  const rollupInputs = mapDailyRollupInputs(year);
  const callsOnly = year?.usage_available === false || rollupInputs.some(row => !isCount(row.tokens));
  const grid = buildHeatmapGrid(rollupInputs, {
    metric: callsOnly ? 'calls' : 'tokens',
    endMs: opts.endMs,
    tzOffsetMinutes: opts.tzOffsetMinutes,
    days,
  });
  const heatmap = { grid, heatmapAvailable };

  if (!opts.native) {
    return {
      empty: true,
      statusText: '只在桌面端记录本机调用',
      tokensText: '缺数据',
      callsText: '暂无数据',
      cacheMetrics: EMPTY_CACHE_METRICS,
      costText: '缺数据',
      degradedText: '',
      ...heatmap,
    };
  }

  const degradedParts: string[] = [];
  if (sources.range?.degraded || sources.year?.degraded) {
    degradedParts.push('本机调用观测降级，数据可能不完整');
  }
  const dropped = Math.max(sources.range?.dropped_events ?? 0, sources.year?.dropped_events ?? 0);
  if (dropped > 0) {
    degradedParts.push(`有 ${formatInteger(dropped)} 次调用未记录`);
  }
  if (opts.yearError) {
    degradedParts.push(opts.yearError);
  }
  if (heatmapAvailable && callsOnly) {
    degradedParts.push('热力图按调用次数着色，年度 token 缺数据');
  }
  const degradedText = degradedParts.join('；');

  if (opts.rangeError) {
    return {
      empty: true,
      statusText: `${opts.rangeLabel} · 读取观测失败：${opts.rangeError}`,
      tokensText: '--',
      callsText: '读取失败',
      cacheMetrics: EMPTY_CACHE_METRICS,
      costText: '--',
      degradedText,
      ...heatmap,
    };
  }

  const range = sources.range?.range;
  if (!range || !(opts.rangeMatchesQuery ?? true)) {
    return {
      empty: true,
      statusText: opts.rangeLoading
        ? `${opts.rangeLabel} · 正在读取本机调用观测…`
        : `${opts.rangeLabel} · 暂无本机调用记录`,
      tokensText: opts.rangeLoading ? '…' : '--',
      callsText: opts.rangeLoading ? '加载中…' : '暂无数据',
      cacheMetrics: EMPTY_CACHE_METRICS,
      costText: opts.rangeLoading ? '…' : '--',
      degradedText,
      ...heatmap,
    };
  }

  const totalCalls = range.total_calls;
  const totalTokens = sources.range?.usage_available !== false && isCount(range.total_tokens)
    ? range.total_tokens : null;
  const fresh = range.fresh_input_tokens;
  const read = range.cache_read_tokens;
  const write = range.cache_write_tokens;
  const cacheMetrics = sources.range?.usage_available !== false && isCount(fresh) && isCount(read) && isCount(write)
    ? formatCacheMetrics({ freshInput: fresh, cacheRead: read, cacheWrite: write })
    : EMPTY_CACHE_METRICS;
  const cost = range.total_cost_usd;

  const empty = totalCalls === 0 && (totalTokens ?? 0) === 0;
  const statusText = opts.rangeLoading
    ? `${opts.rangeLabel} · 正在刷新本机调用观测…`
    : empty
      ? `${opts.rangeLabel} · 暂无本机调用记录`
      : `${opts.rangeLabel} · 已记录 ${formatInteger(totalCalls)} 次调用`;

  const callsParts = [
    `${formatInteger(totalCalls)} 次`,
    range.error_calls > 0 ? `失败 ${formatInteger(range.error_calls)}` : '',
    range.cancelled_calls > 0 ? `取消 ${formatInteger(range.cancelled_calls)}` : '',
  ].filter(Boolean);

  return {
    empty,
    statusText,
    tokensText: totalTokens === null ? '缺数据' : totalTokens > 0
      ? `${formatCompactInteger(totalTokens)} (${formatInteger(totalTokens)})` : '0',
    callsText: callsParts.join(' · '),
    cacheMetrics,
    costText: sources.range?.cost_available !== false && typeof cost === 'number' && Number.isFinite(cost) && cost >= 0
      ? formatUsd(cost) : '缺数据',
    degradedText,
    ...heatmap,
  };
}

// ---------- Card Drawer Review Guard & Hot Handover Copy ----------

export const DRAWER_REVIEW_PRESETS: readonly ReviewPresetOption[] = [
  { value: CUSTOM_REVIEW_PRESET, label: '自定义说明' },
  { value: '✓ 实现与验收均通过', label: '✓ 实现与验收均通过' },
  { value: '✕ 需补充边界测试与修正', label: '✕ 需补充边界测试与修正' },
  { value: '✕ 改动偏离目标，请按报告修改', label: '✕ 改动偏离目标，请按报告修改' },
];

export type PreparedReviewSubmit =
  | {
      readonly ok: true;
      readonly verdict: 'pass' | 'fail';
      readonly note: string | null;
      readonly clearDraft: boolean;
    }
  | {
      readonly ok: false;
      readonly reason: string;
      readonly focus: 'custom' | 'select';
    };

/**
 * Wires Wave 1 `reviewNoteFor` direction guard into `#home-drawer` review actions:
 * - `pass`: rejects `✕` reject presets; when valid, force-strips any rework remark and clears stale draft.
 * - `rework`: rejects `✓` approve presets and (in drawer) empty `__custom__` text; formats preset + supplement cleanly.
 */
export function prepareReviewSubmit(
  kind: 'pass' | 'rework',
  picker: ReviewNotePicker,
  opts: { readonly fromDrawer?: boolean } = {},
): PreparedReviewSubmit {
  const fromDrawer = opts.fromDrawer ?? true;
  const fullPicker: ReviewNotePicker = {
    ...picker,
    presets: picker.presets ?? DRAWER_REVIEW_PRESETS,
  };

  if (kind === 'pass') {
    const check = reviewNoteFor(fullPicker, 'approve');
    if (!check.ok) {
      return { ok: false, reason: check.reason, focus: check.focus };
    }
    return { ok: true, verdict: 'pass', note: null, clearDraft: true };
  }

  // Rework (`fail`): when triggered directly from Today gate card outside drawer with untouched custom picker,
  // allow submitting the AI review report without forcing an extra manual line; inside drawer enforce reviewNoteFor strictly.
  if (!fromDrawer && fullPicker.selected === CUSTOM_REVIEW_PRESET && !fullPicker.customText.trim()) {
    return { ok: true, verdict: 'fail', note: null, clearDraft: false };
  }
  const check = reviewNoteFor(fullPicker, 'reject');
  if (!check.ok) {
    return { ok: false, reason: check.reason, focus: check.focus };
  }
  return { ok: true, verdict: 'fail', note: check.note || null, clearDraft: false };
}

export interface HotHandoverResponse {
  readonly work_id: string;
  readonly prompt: string;
  readonly omitted_middle: number;
  readonly canonical_project_key: string;
}

/** Builds a concise user-facing toast after invoking `card_hot_handover` and attempting clipboard write. */
export function formatHandoverCopyToast(res: HotHandoverResponse, copied: boolean): string {
  const omitted = Math.max(0, Math.floor(res.omitted_middle || 0));
  const detail = omitted > 0 ? `已脱敏，截断中间 ${omitted} 条` : '已脱敏';
  if (copied) {
    return `已复制交接包（${detail}）`;
  }
  return `交接包已生成（${detail}），剪贴板不可用，请检查权限后重试`;
}

// ---------- Baseline Diff Review Status Formatter (Backend IPC deferred to S4) ----------

export const REVIEW_BASE_DEFERRED_NOTICE = '差异审阅抽屉随独立 S4 接入';

export interface ReviewBarView {
  readonly text: string;
  readonly degraded: boolean;
  readonly hunkActionsDisabled: boolean;
  readonly navDisabled: boolean;
  readonly disabledReason: string | null;
  readonly hunkCount: number;
  readonly selectedHunkIndex: number;
}

/** Formats concise review-session status text & hunk action enablement for `#diff-nav`. */
export function formatReviewSessionStatus(state: Readonly<ReviewSessionState>): ReviewBarView {
  if (state.disposed) {
    return {
      text: '审阅会话已关闭',
      degraded: false,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: '审阅会话已关闭',
      hunkCount: 0,
      selectedHunkIndex: 0,
    };
  }
  if (state.lastError && !state.activePath) {
    return {
      text: '差异审阅暂不可用 · ' + state.lastError,
      degraded: true,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: state.lastError,
      hunkCount: 0,
      selectedHunkIndex: 0,
    };
  }
  const fileCount = state.summary?.files.length ?? 0;
  const revTag = `rev ${state.rev}`;
  const drift = state.summary?.headDrifted ? ' · HEAD 已漂移' : '';
  const receiptCount = state.summary?.rejectReceipts?.length ?? 0;
  const receiptSuffix = receiptCount > 0 ? ` · 已保留 ${formatInteger(receiptCount)} 条打回隔离回执` : '';
  const errorSuffix = state.lastError ? ` · 错误：${state.lastError}` : '';

  if (state.loadingFile) {
    const reason = '正在切换并加载文件详情，请稍候';
    return {
      text: `基线审阅（${revTag}）：正在加载 ${state.pendingPath ?? '文件'}…`,
      degraded: false,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: reason,
      hunkCount: 0,
      selectedHunkIndex: 0,
    };
  }
  if (state.busyAction !== null) {
    const verb = state.busyAction === 'accept' ? '接受' : state.busyAction === 'reject' ? '拒绝' : '暂存';
    const reason = '已有审阅写入操作正在执行，请稍候';
    const hunkCount = state.activeDiff?.hunks.length ?? 0;
    return {
      text: `基线审阅（${revTag} · ${state.activePath ?? ''}）：正在${verb}当前块…`,
      degraded: false,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: reason,
      hunkCount,
      selectedHunkIndex: state.selectedHunkIndex,
    };
  }
  if (state.summary?.availability === 'too_large') {
    const reason = '目录体积超过快照上限，已降级';
    return {
      text: `基线审阅（${revTag}）：${reason}${errorSuffix}`,
      degraded: true,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: reason,
      hunkCount: 0,
      selectedHunkIndex: 0,
    };
  }
  if (state.ignoreWhitespace) {
    const reason = '已开启忽略空白（-w），按 hunk 操作已禁用';
    const hunkCount = state.activeDiff?.hunks.length ?? 0;
    return {
      text: `基线审阅（${revTag} · ${fileCount} 文件）：${reason}${errorSuffix}`,
      degraded: false,
      hunkActionsDisabled: true,
      navDisabled: hunkCount <= 1,
      disabledReason: reason,
      hunkCount,
      selectedHunkIndex: state.selectedHunkIndex,
    };
  }
  if (state.activePath && state.mode === 'degraded') {
    const reason = state.degradedReason ?? '文件已进入降级模式，按 hunk 操作已禁用';
    return {
      text: `基线审阅（${revTag} · ${state.activePath}）：${reason}${errorSuffix}`,
      degraded: true,
      hunkActionsDisabled: true,
      navDisabled: true,
      disabledReason: reason,
      hunkCount: state.activeDiff?.hunks.length ?? 0,
      selectedHunkIndex: state.selectedHunkIndex,
    };
  }
  if (state.activePath && state.activeDiff) {
    const hunks = state.activeDiff.hunks.length;
    const clampedIdx = hunks > 0 ? Math.min(state.selectedHunkIndex, hunks - 1) : 0;
    const pos = hunks > 0 ? `第 ${clampedIdx + 1} / ${hunks} 块` : '0 个 hunk';
    return {
      text: `基线审阅（${revTag} · ${state.activePath} · ${pos}${drift}${receiptSuffix}${errorSuffix}）`,
      degraded: false,
      hunkActionsDisabled: hunks === 0,
      navDisabled: hunks <= 1,
      disabledReason: hunks === 0 ? '当前文件无待审 hunk' : null,
      hunkCount: hunks,
      selectedHunkIndex: clampedIdx,
    };
  }
  return {
    text: `基线审阅（${revTag} · ${fileCount} 个待审文件${drift}${receiptSuffix}${errorSuffix}）`,
    degraded: false,
    hunkActionsDisabled: true,
    navDisabled: true,
    disabledReason: state.lastError ?? '请先选择待审文件',
    hunkCount: 0,
    selectedHunkIndex: 0,
  };
}
