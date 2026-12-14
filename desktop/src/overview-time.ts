// Adapted from cursor-byok-next (MIT License, Copyright (c) 2026 sandogeek).
// Local-timezone 5-level discrete contribution heatmap, SnapshotSync stale-response guard,
// and natural-language Chinese/English time parser with strict calendar validation.

const RELATIVE_UNIT_MS: Record<string, number> = {
  分: 60_000,
  分钟: 60_000,
  min: 60_000,
  mins: 60_000,
  minute: 60_000,
  minutes: 60_000,
  小时: 60 * 60_000,
  h: 60 * 60_000,
  hour: 60 * 60_000,
  hours: 60 * 60_000,
  天: 24 * 60 * 60_000,
  d: 24 * 60 * 60_000,
  day: 24 * 60 * 60_000,
  days: 24 * 60 * 60_000,
  周: 7 * 24 * 60 * 60_000,
  w: 7 * 24 * 60 * 60_000,
  week: 7 * 24 * 60 * 60_000,
  weeks: 7 * 24 * 60 * 60_000,
};

export function isLeapYear(year: number): boolean {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

export function daysInMonth(year: number, month: number): number {
  if (month < 1 || month > 12) return 0;
  if (month === 2) return isLeapYear(year) ? 29 : 28;
  return [4, 6, 9, 11].includes(month) ? 30 : 31;
}

function isValidCivilDate(year: number, month: number, day: number): boolean {
  return Number.isInteger(year)
    && Number.isInteger(month)
    && Number.isInteger(day)
    && month >= 1
    && month <= 12
    && day >= 1
    && day <= daysInMonth(year, month);
}

function localDate(parts: RegExpMatchArray): number | null {
  const year = Number(parts[1]);
  const month = Number(parts[2]);
  const day = Number(parts[3]);
  const hour = Number(parts[4] ?? '0');
  const minute = Number(parts[5] ?? '0');
  const second = Number(parts[6] ?? '0');
  if (!isValidCivilDate(year, month, day) || hour > 23 || minute > 59 || second > 59) {
    return null;
  }
  const value = new Date(year, month - 1, day, hour, minute, second);
  return value.getFullYear() === year
    && value.getMonth() === month - 1
    && value.getDate() === day
    && value.getHours() === hour
    && value.getMinutes() === minute
    && value.getSeconds() === second
    ? value.getTime()
    : null;
}

/** Parses natural-language Chinese/English dates and relative phrases, rejecting calendar overflows like 2026-02-30. */
export function parseTimeInput(input: string, now = new Date()): number | null {
  const value = input.trim().toLowerCase();
  if (!value) return null;
  if (value === '现在' || value === 'now') return now.getTime();

  if (value === '今天' || value === 'today') {
    const start = new Date(now);
    start.setHours(0, 0, 0, 0);
    return start.getTime();
  }
  if (value === '昨天' || value === 'yesterday') {
    const start = new Date(now);
    start.setDate(start.getDate() - 1);
    start.setHours(0, 0, 0, 0);
    return start.getTime();
  }

  const relative = value.match(/^(\d+(?:\.\d+)?)\s*(分钟|分|mins?|minutes?|min|小时|hours?|h|天|days?|d|周|weeks?|w)\s*(?:前|ago)$/);
  if (relative) return now.getTime() - Number(relative[1]) * RELATIVE_UNIT_MS[relative[2]!]!;

  if (/^\d{10}$/.test(value)) return Number(value) * 1_000;
  if (/^\d{13}$/.test(value)) return Number(value);

  const normalized = value
    .replace(/年|\//g, '-')
    .replace(/月/g, '-')
    .replace(/日/g, ' ')
    .replace(/时/g, ':')
    .replace(/分(?=\d)/g, ':')
    .replace(/分/g, '')
    .replace(/秒/g, '')
    .trim();
  const local = normalized.match(/^(\d{4})[-.](\d{1,2})[-.](\d{1,2})(?:[ t]+(\d{1,2})(?::(\d{1,2}))?(?::(\d{1,2}))?)?$/);
  if (local) return localDate(local);

  // Reject ISO-like calendar overflows (e.g. "2026-02-30T12:00:00Z") before Date.parse can roll them over.
  const isoPrefix = value.match(/^(\d{4})-(\d{1,2})-(\d{1,2})(?:[ t]|$)/);
  if (isoPrefix && !isValidCivilDate(Number(isoPrefix[1]), Number(isoPrefix[2]), Number(isoPrefix[3]))) {
    return null;
  }

  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

/** Validates a custom time range: both endpoints must be finite and strictly ordered (`startMs < endMs`). */
export function isValidTimeRange(startMs: number | null, endMs: number | null): boolean {
  return startMs !== null && endMs !== null && Number.isFinite(startMs) && Number.isFinite(endMs) && startMs < endMs;
}

export function formatTimeInput(date: Date): string {
  const part = (number: number) => String(number).padStart(2, '0');
  return `${date.getFullYear()}-${part(date.getMonth() + 1)}-${part(date.getDate())} ${part(date.getHours())}:${part(date.getMinutes())}`;
}

const COMPACT_UNITS = [
  { value: 1_000_000_000_000, suffix: 'T' },
  { value: 1_000_000_000, suffix: 'B' },
  { value: 1_000_000, suffix: 'M' },
  { value: 1_000, suffix: 'K' },
] as const;

function normalizeInteger(value: number): number {
  return Number.isFinite(value) ? Math.round(value) : 0;
}

function trimTrailingZeros(value: string): string {
  return value.replace(/\.0$/, '').replace(/(\.\d*[1-9])0+$/, '$1');
}

export function formatInteger(value: number): string {
  return new Intl.NumberFormat('en-US').format(normalizeInteger(value));
}

export function formatCompactInteger(value: number): string {
  const number = normalizeInteger(value);
  const unit = COMPACT_UNITS.find(({ value: threshold }) => Math.abs(number) >= threshold);
  if (!unit) return formatInteger(number);
  const scaled = number / unit.value;
  const fractionDigits = Math.abs(scaled) < 100 ? 1 : 0;
  return `${trimTrailingZeros(scaled.toFixed(fractionDigits))}${unit.suffix}`;
}

export function formatMetricValue(value: number): string {
  const full = formatInteger(value);
  const compact = formatCompactInteger(value);
  return full === compact ? full : `${full} (${compact})`;
}

export function calculateRate(numerator: number, denominator: number): number | null {
  return denominator > 0 ? numerator / denominator : null;
}

/** Primary cache reuse metric: cacheRead / (freshInput + cacheRead + cacheWrite). */
export function calculateCacheReuse(freshInput: number, cacheRead: number, cacheWrite: number): number | null {
  return calculateRate(cacheRead, freshInput + cacheRead + cacheWrite);
}

/** Secondary read-only cache hit metric: cacheRead / (freshInput + cacheRead). */
export function calculateCacheHitReadOnly(freshInput: number, cacheRead: number): number | null {
  return calculateRate(cacheRead, freshInput + cacheRead);
}

/** Monotonic request-revision guard preventing stale async polls from overwriting newer state. */
export class SnapshotSync {
  private revision = 0;

  begin(): number {
    this.revision += 1;
    return this.revision;
  }

  invalidate(): void {
    this.revision += 1;
  }

  isLatest(revision: number): boolean {
    return revision === this.revision;
  }
}

export type CalendarLevel = '0' | '1' | '2' | '3' | '4';

export interface CalendarSeriesBucket {
  bucketStartMs: number;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
}

export interface CalendarCell {
  week: string;
  weekIndex: number;
  weekday: string;
  date: string;
  tokens: number;
  level: CalendarLevel;
}

export interface CalendarMonthTick {
  weekIndex: number;
  monthIndex: number;
}

export interface ContributionCalendarData {
  cells: CalendarCell[];
  weeks: string[];
  monthTicks: CalendarMonthTick[];
}

export interface ContributionCalendarOptions {
  /** Number of trailing days to display (defaults to 365; pass 366 for a full leap year). */
  days?: number;
  /** Local timezone offset east of UTC in minutes (e.g. +480 for UTC+8); defaults to host offset at endMs. */
  tzOffsetMinutes?: number;
}

export const CALENDAR_DAYS = 365;
export const MIN_MONTH_TICK_COLUMN_GAP = 4;
const DAY_MS = 24 * 60 * 60_000;

function mondayIndexUtc(date: Date): number {
  return (date.getUTCDay() + 6) % 7;
}

function localDayKey(ms: number, tzOffsetMs: number): string {
  const shifted = new Date(ms + tzOffsetMs);
  const y = shifted.getUTCFullYear();
  const m = String(shifted.getUTCMonth() + 1).padStart(2, '0');
  const d = String(shifted.getUTCDate()).padStart(2, '0');
  return `${y}-${m}-${d}`;
}

/**
 * Builds a Monday-first contribution heatmap aligned to local timezone midnight
 * (fixing upstream UTC+8 00:00–07:59 mis-bucketing), with 5 discrete levels `"0".."4"`
 * (0 tokens always maps to `"0"` neutral gray even when all days are zero) and
 * `MIN_MONTH_TICK_COLUMN_GAP = 4` month-label anti-collision.
 */
export function buildContributionCalendar(
  series: ReadonlyArray<CalendarSeriesBucket>,
  endMs: number,
  options: ContributionCalendarOptions = {},
): ContributionCalendarData {
  const spanDays = Math.max(1, Math.floor(options.days ?? CALENDAR_DAYS));
  const tzOffsetMinutes = options.tzOffsetMinutes ?? -new Date(endMs).getTimezoneOffset();
  const tzOffsetMs = tzOffsetMinutes * 60_000;

  const tokensByDate = new Map<string, number>();
  for (const bucket of series) {
    const key = localDayKey(bucket.bucketStartMs, tzOffsetMs);
    const tokens =
      bucket.inputTokens +
      bucket.cacheReadTokens +
      bucket.cacheWriteTokens +
      bucket.outputTokens;
    tokensByDate.set(key, (tokensByDate.get(key) ?? 0) + tokens);
  }

  // Align the inclusive last day to local midnight in shifted UTC space.
  const shiftedLast = new Date(Math.max(0, endMs - 1) + tzOffsetMs);
  shiftedLast.setUTCHours(0, 0, 0, 0);
  const firstDayShiftedMs = shiftedLast.getTime() - (spanDays - 1) * DAY_MS;
  const calendarStartShiftedMs = firstDayShiftedMs - mondayIndexUtc(new Date(firstDayShiftedMs)) * DAY_MS;

  const days = Array.from({ length: spanDays }, (_, offset) => {
    const shifted = new Date(firstDayShiftedMs + offset * DAY_MS);
    const y = shifted.getUTCFullYear();
    const m = shifted.getUTCMonth();
    const d = shifted.getUTCDate();
    const key = `${y}-${String(m + 1).padStart(2, '0')}-${String(d).padStart(2, '0')}`;
    const daysFromStart = Math.round((shifted.getTime() - calendarStartShiftedMs) / DAY_MS);
    const weekIndex = Math.floor(daysFromStart / 7);
    return {
      week: `w${weekIndex}`,
      weekIndex,
      weekday: String(mondayIndexUtc(shifted)),
      date: key,
      monthKey: `${y}-${m}`,
      monthIndex: m,
      tokens: tokensByDate.get(key) ?? 0,
    };
  });

  const maximum = Math.max(1, ...days.map((day) => day.tokens));
  const cells: CalendarCell[] = days.map((day) => {
    const level: CalendarLevel =
      day.tokens === 0
        ? '0'
        : (String(Math.max(1, Math.min(4, Math.ceil((day.tokens / maximum) * 4)))) as CalendarLevel);
    return {
      week: day.week,
      weekIndex: day.weekIndex,
      weekday: day.weekday,
      date: day.date,
      tokens: day.tokens,
      level,
    };
  });

  const weekCount = (cells.at(-1)?.weekIndex ?? 0) + 1;
  const weeks = Array.from({ length: weekCount }, (_, index) => `w${index}`);

  const monthTicks: CalendarMonthTick[] = [];
  let seenMonthKey = '';
  let lastKeptWeek = -Infinity;
  for (const day of days) {
    if (day.monthKey === seenMonthKey) continue;
    seenMonthKey = day.monthKey;
    if (day.weekIndex - lastKeptWeek < MIN_MONTH_TICK_COLUMN_GAP) continue;
    lastKeptWeek = day.weekIndex;
    monthTicks.push({ weekIndex: day.weekIndex, monthIndex: day.monthIndex });
  }

  return { cells, weeks, monthTicks };
}
