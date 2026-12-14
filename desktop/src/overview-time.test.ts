import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  MIN_MONTH_TICK_COLUMN_GAP,
  SnapshotSync,
  buildContributionCalendar,
  calculateCacheHitReadOnly,
  calculateCacheReuse,
  calculateRate,
  formatCompactInteger,
  formatMetricValue,
  formatTimeInput,
  isLeapYear,
  isValidTimeRange,
  parseTimeInput,
} from './overview-time.ts';

test('parseTimeInput handles Chinese/English relative phrases, unix timestamps, and rejects calendar overflow', () => {
  const now = new Date(2026, 7, 23, 18, 0, 0);
  assert.equal(parseTimeInput('now', now), now.getTime());
  assert.equal(parseTimeInput('现在', now), now.getTime());

  const today = parseTimeInput('today', now);
  assert.notEqual(today, null);
  assert.equal(new Date(today!).getHours(), 0);
  assert.equal(parseTimeInput('今天', now), today);
  assert.equal(parseTimeInput('昨天', now), new Date(2026, 7, 22, 0, 0, 0).getTime());

  assert.equal(parseTimeInput('1小时前', now), now.getTime() - 60 * 60_000);
  assert.equal(parseTimeInput('2 hours ago', now), now.getTime() - 2 * 60 * 60_000);
  assert.equal(parseTimeInput('15分钟前', now), now.getTime() - 15 * 60_000);
  assert.equal(parseTimeInput('2026-08-23 09:00', now), new Date(2026, 7, 23, 9, 0, 0).getTime());
  assert.equal(parseTimeInput('2026年8月23日 09时05分', now), new Date(2026, 7, 23, 9, 5, 0).getTime());
  assert.equal(parseTimeInput('1700000000', now), 1_700_000_000_000);
  assert.equal(parseTimeInput('1700000000123', now), 1_700_000_000_123);

  // Calendar overflow rejection: 2026-02-30, 2026-02-29, ISO overflow, and invalid range.
  assert.equal(parseTimeInput('2026-02-30', now), null);
  assert.equal(parseTimeInput('2026-02-29', now), null);
  assert.equal(parseTimeInput('2026年2月30日', now), null);
  assert.equal(parseTimeInput('2026-02-30T12:00:00Z', now), null);
  assert.equal(parseTimeInput('2026-04-31', now), null);
  assert.equal(parseTimeInput('bad', now), null);
  assert.equal(parseTimeInput('', now), null);

  // Leap year 2024-02-29 is accepted.
  assert.equal(isLeapYear(2024), true);
  assert.equal(isLeapYear(2026), false);
  assert.equal(parseTimeInput('2024-02-29', now), new Date(2024, 1, 29, 0, 0, 0).getTime());
  assert.equal(parseTimeInput('2024年2月29日 08时30分', now), new Date(2024, 1, 29, 8, 30, 0).getTime());

  // Range ordering rejects start >= end.
  assert.equal(isValidTimeRange(100, 200), true);
  assert.equal(isValidTimeRange(200, 200), false);
  assert.equal(isValidTimeRange(300, 200), false);
  assert.equal(isValidTimeRange(null, 200), false);
});

test('formatTimeInput, compact metrics, and cache reuse vs read-only hit rate', () => {
  assert.equal(formatTimeInput(new Date(2026, 7, 23, 9, 5, 0)), '2026-08-23 09:05');
  assert.equal(formatCompactInteger(42), '42');
  assert.equal(formatCompactInteger(1_200), '1.2K');
  assert.equal(formatCompactInteger(1_000_000), '1M');
  assert.equal(formatMetricValue(42), '42');
  assert.equal(formatMetricValue(1_200), '1,200 (1.2K)');
  assert.equal(calculateRate(1, 4), 0.25);
  assert.equal(calculateRate(0, 0), null);

  // Primary cacheReuse includes cacheWrite in denominator; read-only cacheHit excludes it.
  assert.equal(calculateCacheReuse(100, 200, 700), 0.2);
  assert.equal(calculateCacheHitReadOnly(100, 200), 200 / 300);
  assert.equal(calculateCacheReuse(0, 0, 0), null);
});

test('SnapshotSync monotonic sequence discards stale out-of-order responses and invalidates on unmount', () => {
  const sync = new SnapshotSync();
  const poll = sync.begin();
  assert.equal(sync.isLatest(poll), true);
  const clear = sync.begin();
  assert.equal(sync.isLatest(poll), false);
  assert.equal(sync.isLatest(clear), true);
  sync.invalidate();
  assert.equal(sync.isLatest(clear), false);
});

test('buildContributionCalendar forces all-zero grid to level "0", Monday-first 53 columns, and month tick gap >= 4', () => {
  // 2026-12-05 is Saturday (weekday "5"); 365 days span 53 Monday-first columns.
  const endMs = Date.UTC(2026, 11, 5, 12, 0, 0);
  const empty = buildContributionCalendar([], endMs, { tzOffsetMinutes: 0 });
  assert.equal(empty.cells.length, 365);
  assert.equal(empty.cells.every((cell) => cell.tokens === 0 && cell.level === '0'), true);
  assert.equal(empty.weeks.length, 53);
  assert.equal(empty.cells[0]!.date, '2025-12-06');
  assert.equal(empty.cells[0]!.weekday, '5'); // 2025-12-06 is Saturday (Monday=0 -> 5)
  assert.equal(empty.cells.at(-1)!.date, '2026-12-05');
  assert.equal(empty.cells.at(-1)!.weekday, '5'); // 2026-12-05 is Saturday (Monday=0 -> 5)
  assert.ok(empty.monthTicks.length >= 11 && empty.monthTicks.length <= 13);
  for (let i = 1; i < empty.monthTicks.length; i++) {
    assert.ok(empty.monthTicks[i]!.weekIndex - empty.monthTicks[i - 1]!.weekIndex >= MIN_MONTH_TICK_COLUMN_GAP);
    assert.ok(empty.monthTicks[i]!.monthIndex >= 0 && empty.monthTicks[i]!.monthIndex <= 11);
  }

  const dayMs = 24 * 60 * 60_000;
  const latestDay = Date.UTC(2026, 11, 5, 0, 0, 0);
  const mixed = buildContributionCalendar(
    [
      { bucketStartMs: latestDay, inputTokens: 1_000, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0 },
      { bucketStartMs: latestDay - dayMs, inputTokens: 700, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0 },
      { bucketStartMs: latestDay - 2 * dayMs, inputTokens: 400, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0 },
      { bucketStartMs: latestDay - 3 * dayMs, inputTokens: 100, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 0 },
    ],
    endMs,
    { tzOffsetMinutes: 0 },
  );
  const byDate = new Map(mixed.cells.map((cell) => [cell.date, cell]));
  assert.equal(byDate.get('2026-12-05')?.level, '4');
  assert.equal(byDate.get('2026-12-04')?.level, '3');
  assert.equal(byDate.get('2026-12-03')?.level, '2');
  assert.equal(byDate.get('2026-12-02')?.level, '1');
  assert.equal(byDate.get('2026-12-01')?.level, '0');
});

test('buildContributionCalendar aligns UTC+8 early-morning calls to local day and supports 366-day leap year', () => {
  // 2026-12-07 02:30+08:00 == 2026-12-06T18:30:00Z -> must bucket into local 2026-12-07, NOT UTC 2026-12-06!
  const earlyMorningUtc8 = Date.UTC(2026, 11, 6, 18, 30, 0);
  const endUtc8 = Date.UTC(2026, 11, 7, 1, 0, 0); // 2026-12-07 09:00+08:00
  const calUtc8 = buildContributionCalendar(
    [{ bucketStartMs: earlyMorningUtc8, inputTokens: 500, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 100 }],
    endUtc8,
    { tzOffsetMinutes: 480 },
  );
  const byDate = new Map(calUtc8.cells.map((c) => [c.date, c]));
  assert.equal(byDate.get('2026-12-07')?.tokens, 600);
  assert.equal(byDate.get('2026-12-07')?.level, '4');
  assert.equal(byDate.get('2026-12-06')?.tokens, 0);
  assert.equal(byDate.get('2026-12-06')?.level, '0');

  // Leap year 2024: 366 full days from 2024-01-01 to 2024-12-31 including 2024-02-29.
  const leapEnd = Date.UTC(2024, 11, 31, 12, 0, 0);
  const leapCal = buildContributionCalendar(
    [{ bucketStartMs: Date.UTC(2024, 1, 29, 8, 0, 0), inputTokens: 250, cacheReadTokens: 0, cacheWriteTokens: 0, outputTokens: 50 }],
    leapEnd,
    { days: 366, tzOffsetMinutes: 0 },
  );
  assert.equal(leapCal.cells.length, 366);
  assert.equal(leapCal.cells[0]!.date, '2024-01-01');
  assert.equal(leapCal.cells.at(-1)!.date, '2024-12-31');
  const leapDay = leapCal.cells.find((c) => c.date === '2024-02-29');
  assert.ok(leapDay);
  assert.equal(leapDay.tokens, 300);
  assert.equal(leapDay.level, '4');
  assert.equal(leapDay.weekday, '3'); // 2024-02-29 is Thursday (Monday=0 -> 3)
});
