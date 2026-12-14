// Adapted from cursor-byok-next (MIT License, Copyright (c) 2026 sandogeek).
// Local-date 365-day / 53-column Monday-first contribution heatmap grid builder,
// zero-dependency accessible SVG renderer, and dual-metric cache efficiency formatter.

import { calculateCacheHitReadOnly, calculateCacheReuse, MIN_MONTH_TICK_COLUMN_GAP } from './overview-time.ts';

export { MIN_MONTH_TICK_COLUMN_GAP };

export const DEFAULT_HEATMAP_DAYS = 365;
export const HEATMAP_DEFAULT_PALETTE: readonly [string, string, string, string, string] = [
  '#e5e7eb',
  '#bbf7d0',
  '#86efac',
  '#22c55e',
  '#15803d',
];

export const DEFAULT_MONTH_LABELS: readonly string[] = [
  '1月',
  '2月',
  '3月',
  '4月',
  '5月',
  '6月',
  '7月',
  '8月',
  '9月',
  '10月',
  '11月',
  '12月',
];

export type HeatmapLevel = 0 | 1 | 2 | 3 | 4;
export type HeatmapLevelKey = '0' | '1' | '2' | '3' | '4';

export interface DailyRollupInput {
  /** Local civil date in `YYYY-MM-DD` (matches `telemetry.rs` `daily_rollup.local_day`). */
  readonly localDay?: string;
  /** Optional UTC timestamp fallback when `localDay` is omitted. */
  readonly bucketStartMs?: number;
  /** Pre-summed total tokens for the day (used directly when provided). */
  readonly tokens?: number;
  readonly calls?: number;
  readonly freshInputTokens?: number;
  readonly inputTokens?: number;
  readonly cacheReadTokens?: number;
  readonly cacheWriteTokens?: number;
  readonly outputTokens?: number;
}

export interface HeatmapCell {
  readonly date: string;
  readonly weekIndex: number;
  /** Monday-first row index: `0 = Mon .. 6 = Sun`. */
  readonly weekday: number;
  readonly tokens: number;
  readonly calls: number;
  readonly level: HeatmapLevel;
  readonly levelKey: HeatmapLevelKey;
}

export interface HeatmapMonthTick {
  readonly weekIndex: number;
  readonly monthIndex: number;
  readonly label: string;
}

export interface HeatmapGrid {
  readonly metric: 'tokens' | 'calls';
  readonly startDate: string;
  readonly endDate: string;
  readonly days: number;
  readonly weeks: number;
  readonly maxTokens: number;
  readonly totalTokens: number;
  readonly totalCalls: number;
  readonly cells: readonly HeatmapCell[];
  readonly monthTicks: readonly HeatmapMonthTick[];
}

export interface BuildHeatmapOptions {
  readonly metric?: HeatmapGrid['metric'];
  /** Inclusive end local date (`YYYY-MM-DD`). Takes precedence over `endMs`. */
  readonly endLocalDay?: string;
  /** Inclusive end epoch ms (used when `endLocalDay` is omitted). */
  readonly endMs?: number;
  /** Local timezone offset east of UTC in minutes (e.g. +480 for UTC+8). */
  readonly tzOffsetMinutes?: number;
  /** Number of trailing calendar days (defaults to 365; pass 366 for leap year). */
  readonly days?: number;
  /** Custom 12-entry month labels (Jan..Dec). */
  readonly monthLabels?: readonly string[];
}

export interface RenderHeatmapSvgOptions {
  readonly title?: string;
  readonly ariaLabel?: string;
  readonly cellSize?: number;
  readonly cellGap?: number;
  readonly padding?: number;
  readonly palette?: readonly [string, string, string, string, string];
  readonly formatCellTitle?: (cell: HeatmapCell) => string;
}

export interface CacheMetricsInput {
  readonly freshInput: number;
  readonly cacheRead: number;
  readonly cacheWrite: number;
}

export interface FormattedCacheMetrics {
  /** Primary metric: `cacheRead / (freshInput + cacheRead + cacheWrite)` (`null` when denominator is 0). */
  readonly cacheReuse: number | null;
  readonly cacheReuseLabel: string;
  /** Secondary read-only metric: `cacheRead / (freshInput + cacheRead)` (`null` when denominator is 0). */
  readonly cacheReadRate: number | null;
  readonly cacheReadRateLabel: string;
  readonly totalPromptTokens: number;
}

const DAY_MS = 24 * 60 * 60_000;

function pad2(n: number): string {
  return String(n).padStart(2, '0');
}

function formatUtcDay(ms: number): string {
  const d = new Date(ms);
  return `${d.getUTCFullYear()}-${pad2(d.getUTCMonth() + 1)}-${pad2(d.getUTCDate())}`;
}

function parseLocalDayToUtcMidnightMs(localDay: string): number {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(localDay.trim());
  if (!m) {
    throw new Error(`无效的本地日期格式（需 YYYY-MM-DD）: ${localDay}`);
  }
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  const ms = Date.UTC(year, month - 1, day);
  const check = new Date(ms);
  if (
    check.getUTCFullYear() !== year
    || check.getUTCMonth() !== month - 1
    || check.getUTCDate() !== day
  ) {
    throw new Error(`无效的公历日期: ${localDay}`);
  }
  return ms;
}

/** Returns Monday-first weekday index (`0 = Mon .. 6 = Sun`) for a UTC-midnight civil date. */
export function mondayWeekdayOfLocalDay(localDay: string): number {
  const ms = parseLocalDayToUtcMidnightMs(localDay);
  return (new Date(ms).getUTCDay() + 6) % 7;
}

/**
 * Computes the 5-level discrete intensity (`0 | 1 | 2 | 3 | 4`):
 * - `tokens <= 0` (or non-finite) ALWAYS maps to `0` (neutral gray; fixes upstream all-zero green bug).
 * - Positive values always map cleanly into `1..4` with zero division-by-zero / `NaN` risk,
 *   including when every active day has the exact same positive token count.
 */
export function computeHeatmapLevel(tokens: number, maxTokens: number): HeatmapLevel {
  if (!Number.isFinite(tokens) || tokens <= 0) return 0;
  if (!Number.isFinite(maxTokens) || maxTokens <= 0) return 1;
  const ratio = tokens / maxTokens;
  const scaled = Math.ceil(ratio * 4);
  if (scaled <= 1) return 1;
  if (scaled === 2) return 2;
  if (scaled === 3) return 3;
  return 4;
}

function resolveRowTokens(row: DailyRollupInput): number {
  if (typeof row.tokens === 'number') {
    return Number.isFinite(row.tokens) && row.tokens > 0 ? row.tokens : 0;
  }
  const fresh = row.freshInputTokens ?? row.inputTokens ?? 0;
  const read = row.cacheReadTokens ?? 0;
  const write = row.cacheWriteTokens ?? 0;
  const out = row.outputTokens ?? 0;
  const sum = fresh + read + write + out;
  return Number.isFinite(sum) && sum > 0 ? sum : 0;
}

/**
 * Builds a Monday-first (`0=Mon..6=Sun`) local-date contribution heatmap grid
 * with 5 discrete levels (`0..4`) and `MIN_MONTH_TICK_COLUMN_GAP = 4` label anti-collision.
 */
export function buildHeatmapGrid(
  rows: readonly DailyRollupInput[],
  options: BuildHeatmapOptions = {},
): HeatmapGrid {
  const metric = options.metric ?? 'tokens';
  const spanDays = Math.max(1, Math.floor(options.days ?? DEFAULT_HEATMAP_DAYS));
  const tzOffsetMinutes =
    options.tzOffsetMinutes
    ?? (options.endMs !== undefined ? -new Date(options.endMs).getTimezoneOffset() : 0);
  const tzOffsetMs = tzOffsetMinutes * 60_000;
  const monthLabels = options.monthLabels && options.monthLabels.length === 12
    ? options.monthLabels
    : DEFAULT_MONTH_LABELS;

  const endMidnightMs = options.endLocalDay !== undefined
    ? parseLocalDayToUtcMidnightMs(options.endLocalDay)
    : (() => {
        const anchor = options.endMs ?? Date.now();
        const shifted = new Date(Math.max(0, anchor - 1) + tzOffsetMs);
        return Date.UTC(shifted.getUTCFullYear(), shifted.getUTCMonth(), shifted.getUTCDate());
      })();

  const byDay = new Map<string, { tokens: number; calls: number }>();
  for (const row of rows) {
    const tokens = resolveRowTokens(row);
    const calls = nonNegativeFinite(row.calls ?? 0);
    let key: string | null = null;
    if (row.localDay) {
      key = formatUtcDay(parseLocalDayToUtcMidnightMs(row.localDay));
    } else if (typeof row.bucketStartMs === 'number' && Number.isFinite(row.bucketStartMs)) {
      key = formatUtcDay(row.bucketStartMs + tzOffsetMs);
    }
    if (!key) continue;
    const prior = byDay.get(key);
    byDay.set(key, { tokens: (prior?.tokens ?? 0) + tokens, calls: (prior?.calls ?? 0) + calls });
  }

  const startMidnightMs = endMidnightMs - (spanDays - 1) * DAY_MS;
  const startWeekday = (new Date(startMidnightMs).getUTCDay() + 6) % 7;
  const gridOriginMs = startMidnightMs - startWeekday * DAY_MS;

  const rawDays: Array<{
    date: string;
    weekIndex: number;
    weekday: number;
    monthKey: string;
    monthIndex: number;
    tokens: number;
    calls: number;
  }> = [];

  let maxTokens = 0;
  let totalTokens = 0;
  let maxCalls = 0;
  let totalCalls = 0;

  for (let offset = 0; offset < spanDays; offset++) {
    const dayMs = startMidnightMs + offset * DAY_MS;
    const d = new Date(dayMs);
    const y = d.getUTCFullYear();
    const m = d.getUTCMonth();
    const day = d.getUTCDate();
    const date = `${y}-${pad2(m + 1)}-${pad2(day)}`;
    const daysFromOrigin = Math.round((dayMs - gridOriginMs) / DAY_MS);
    const weekIndex = Math.floor(daysFromOrigin / 7);
    const weekday = (d.getUTCDay() + 6) % 7;
    const { tokens, calls } = byDay.get(date) ?? { tokens: 0, calls: 0 };
    maxTokens = Math.max(tokens, maxTokens);
    maxCalls = Math.max(calls, maxCalls);
    totalTokens += tokens;
    totalCalls += calls;
    rawDays.push({
      date,
      weekIndex,
      weekday,
      monthKey: `${y}-${m}`,
      monthIndex: m,
      tokens,
      calls,
    });
  }

  const cells: HeatmapCell[] = rawDays.map((day) => {
    const level = metric === 'calls'
      ? computeHeatmapLevel(day.calls, maxCalls)
      : computeHeatmapLevel(day.tokens, maxTokens);
    return {
      date: day.date,
      weekIndex: day.weekIndex,
      weekday: day.weekday,
      tokens: day.tokens,
      calls: day.calls,
      level,
      levelKey: String(level) as HeatmapLevelKey,
    };
  });

  const weeks = (cells.at(-1)?.weekIndex ?? 0) + 1;
  const monthTicks: HeatmapMonthTick[] = [];
  let seenMonthKey = '';
  let lastKeptWeek = -Infinity;
  for (const day of rawDays) {
    if (day.monthKey === seenMonthKey) continue;
    seenMonthKey = day.monthKey;
    if (day.weekIndex - lastKeptWeek < MIN_MONTH_TICK_COLUMN_GAP) continue;
    lastKeptWeek = day.weekIndex;
    monthTicks.push({
      weekIndex: day.weekIndex,
      monthIndex: day.monthIndex,
      label: monthLabels[day.monthIndex] ?? `${day.monthIndex + 1}月`,
    });
  }

  return {
    metric,
    startDate: rawDays[0]?.date ?? formatUtcDay(startMidnightMs),
    endDate: rawDays.at(-1)?.date ?? formatUtcDay(endMidnightMs),
    days: spanDays,
    weeks,
    maxTokens,
    totalTokens,
    totalCalls,
    cells,
    monthTicks,
  };
}

/** Strict XML attribute & element text escaper (`&`, `<`, `>`, `"`, `'`). */
export function escapeXml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

/**
 * Renders a `HeatmapGrid` as a zero-dependency, accessible inline SVG string.
 * Escapes all dynamic text/attribute content against XML/XSS injection.
 */
export function renderHeatmapSvg(
  grid: HeatmapGrid,
  options: RenderHeatmapSvgOptions = {},
): string {
  const cellSize = Math.max(4, Math.floor(options.cellSize ?? 11));
  const cellGap = Math.max(1, Math.floor(options.cellGap ?? 3));
  const padding = Math.max(0, Math.floor(options.padding ?? 8));
  const step = cellSize + cellGap;
  const labelHeight = 16;
  const palette = options.palette ?? HEATMAP_DEFAULT_PALETTE;
  const title = options.title ?? `年度用量热力图 (${grid.startDate} ~ ${grid.endDate})`;
  const ariaLabel = options.ariaLabel ?? title;

  const gridWidth = Math.max(1, grid.weeks) * step - cellGap;
  const gridHeight = 7 * step - cellGap;
  const width = padding * 2 + gridWidth;
  const height = padding * 2 + gridHeight + labelHeight;

  const rects = grid.cells.map((cell) => {
    const x = padding + cell.weekIndex * step;
    const y = padding + cell.weekday * step;
    const fill = escapeXml(palette[cell.level] ?? HEATMAP_DEFAULT_PALETTE[0]);
    const cellTitle = options.formatCellTitle
      ? options.formatCellTitle(cell)
      : `${cell.date}: ${grid.metric === 'calls' ? cell.calls + ' 次调用' : cell.tokens + ' tokens'}`;
    const metric = grid.metric === 'calls' ? `data-calls="${cell.calls}"` : `data-tokens="${cell.tokens}"`;
    return `<rect x="${x}" y="${y}" width="${cellSize}" height="${cellSize}" rx="2" fill="${fill}" data-date="${escapeXml(cell.date)}" data-level="${cell.levelKey}" ${metric}><title>${escapeXml(cellTitle)}</title></rect>`;
  });

  const labelY = padding + gridHeight + labelHeight - 2;
  const ticks = grid.monthTicks.map((tick) => {
    const x = padding + tick.weekIndex * step;
    return `<text x="${x}" y="${labelY}" class="heatmap-month">${escapeXml(tick.label)}</text>`;
  });

  return [
    `<svg viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" role="img" aria-label="${escapeXml(ariaLabel)}">`,
    `<title>${escapeXml(title)}</title>`,
    `<g class="heatmap-cells">${rects.join('')}</g>`,
    `<g class="heatmap-months">${ticks.join('')}</g>`,
    `</svg>`,
  ].join('');
}

function nonNegativeFinite(value: number): number {
  return Number.isFinite(value) && value > 0 ? value : 0;
}

function formatPercent(rate: number | null, digits = 1): string {
  if (rate === null || !Number.isFinite(rate)) return '--';
  return `${(rate * 100).toFixed(digits)}%`;
}

/**
 * Formats dual-metric cache efficiency:
 * - Primary: `cacheReuse = cacheRead / (freshInput + cacheRead + cacheWrite)` (accounts for cache writes)
 * - Secondary: `cacheReadRate = cacheRead / (freshInput + cacheRead)` (read-only hit rate)
 * Zero denominators safely return `null` and `"--"`.
 */
export function formatCacheMetrics(
  input: CacheMetricsInput,
  fractionDigits = 1,
): FormattedCacheMetrics {
  const freshInput = nonNegativeFinite(input.freshInput);
  const cacheRead = nonNegativeFinite(input.cacheRead);
  const cacheWrite = nonNegativeFinite(input.cacheWrite);
  const totalPromptTokens = freshInput + cacheRead + cacheWrite;
  const cacheReuse = calculateCacheReuse(freshInput, cacheRead, cacheWrite);
  const cacheReadRate = calculateCacheHitReadOnly(freshInput, cacheRead);
  return {
    cacheReuse,
    cacheReuseLabel: formatPercent(cacheReuse, fractionDigits),
    cacheReadRate,
    cacheReadRateLabel: formatPercent(cacheReadRate, fractionDigits),
    totalPromptTokens,
  };
}
