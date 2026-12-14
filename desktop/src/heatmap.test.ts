import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  buildHeatmapGrid,
  computeHeatmapLevel,
  escapeXml,
  formatCacheMetrics,
  HEATMAP_DEFAULT_PALETTE,
  MIN_MONTH_TICK_COLUMN_GAP,
  mondayWeekdayOfLocalDay,
  renderHeatmapSvg,
} from './heatmap.ts';

test('all-zero dataset maps every cell to level 0 neutral gray (never green)', () => {
  const grid = buildHeatmapGrid([], { endLocalDay: '2026-12-07' });
  assert.equal(grid.days, 365);
  assert.equal(grid.cells.length, 365);
  assert.equal(grid.weeks, 53);
  assert.equal(grid.maxTokens, 0);
  assert.equal(grid.totalTokens, 0);
  assert.ok(grid.cells.every((c) => c.level === 0 && c.levelKey === '0' && c.tokens === 0));

  const svg = renderHeatmapSvg(grid);
  assert.ok(svg.includes(`fill="${HEATMAP_DEFAULT_PALETTE[0]}"`));
  assert.equal(svg.includes(`fill="${HEATMAP_DEFAULT_PALETTE[4]}"`), false);
});

test('Monday-first alignment places known Monday 2026-12-07 on row 0 and Sunday 2026-12-06 on row 6', () => {
  assert.equal(mondayWeekdayOfLocalDay('2026-12-07'), 0);
  assert.equal(mondayWeekdayOfLocalDay('2026-12-06'), 6);
  assert.equal(mondayWeekdayOfLocalDay('2026-12-08'), 1);

  const grid = buildHeatmapGrid(
    [{ localDay: '2026-12-07', tokens: 1_200 }],
    { endLocalDay: '2026-12-07' },
  );
  const mon = grid.cells.find((c) => c.date === '2026-12-07');
  const sun = grid.cells.find((c) => c.date === '2026-12-06');
  assert.ok(mon && sun);
  assert.equal(mon.weekday, 0);
  assert.equal(sun.weekday, 6);
  assert.equal(mon.weekIndex, sun.weekIndex + 1);
  assert.equal(mon.tokens, 1_200);
  assert.equal(mon.level, 4);
});

test('leap year 2024 includes 2024-02-29 accurately across 366 days', () => {
  const grid = buildHeatmapGrid(
    [{ localDay: '2024-02-29', freshInputTokens: 400, outputTokens: 100 }],
    { endLocalDay: '2024-12-31', days: 366 },
  );
  assert.equal(grid.days, 366);
  assert.equal(grid.startDate, '2024-01-01');
  assert.equal(grid.endDate, '2024-12-31');
  const leap = grid.cells.find((c) => c.date === '2024-02-29');
  assert.ok(leap);
  assert.equal(leap.tokens, 500);
  assert.equal(leap.weekday, mondayWeekdayOfLocalDay('2024-02-29')); // Thursday = 3
  assert.equal(leap.weekday, 3);
  assert.equal(leap.level, 4);
});

test('month ticks enforce MIN_MONTH_TICK_COLUMN_GAP = 4 to prevent label collisions', () => {
  // Start on 2025-12-29 (week 0) so Jan 1 2026 also lands in week 0 -> gap < 4 drops collision!
  const grid = buildHeatmapGrid([], { endLocalDay: '2026-12-28', days: 365 });
  assert.equal(grid.startDate, '2025-12-29');
  assert.ok(grid.monthTicks.length >= 10);
  for (let i = 1; i < grid.monthTicks.length; i++) {
    const gap = grid.monthTicks[i]!.weekIndex - grid.monthTicks[i - 1]!.weekIndex;
    assert.ok(
      gap >= MIN_MONTH_TICK_COLUMN_GAP,
      `month tick gap ${gap} < ${MIN_MONTH_TICK_COLUMN_GAP} at index ${i}`,
    );
  }
});

test('equal positive values produce deterministic level without NaN or divide-by-zero', () => {
  assert.equal(computeHeatmapLevel(0, 0), 0);
  assert.equal(computeHeatmapLevel(-5, 100), 0);
  assert.equal(computeHeatmapLevel(Number.NaN, 100), 0);
  assert.equal(computeHeatmapLevel(500, 500), 4);
  assert.equal(computeHeatmapLevel(1, 1_000_000), 1);

  const grid = buildHeatmapGrid(
    [
      { localDay: '2026-12-01', tokens: 250 },
      { localDay: '2026-12-03', tokens: 250 },
      { localDay: '2026-12-05', tokens: 250 },
    ],
    { endLocalDay: '2026-12-07', days: 7 },
  );
  const active = grid.cells.filter((c) => c.tokens > 0);
  const zero = grid.cells.filter((c) => c.tokens === 0);
  assert.equal(active.length, 3);
  assert.equal(zero.length, 4);
  assert.ok(active.every((c) => c.level === 4 && Number.isInteger(c.level)));
  assert.ok(zero.every((c) => c.level === 0));
});

test('renderHeatmapSvg escapes all XML/XSS special characters and emits accessible attributes', () => {
  const payload = `<script>alert("x" & 'y')</script>`;
  assert.equal(escapeXml(`&<>"'`), '&amp;&lt;&gt;&quot;&#39;');

  const grid = buildHeatmapGrid(
    [{ localDay: '2026-12-07', tokens: 42 }],
    {
      endLocalDay: '2026-12-07',
      days: 7,
      monthLabels: Array.from({ length: 12 }, () => `M<1>&"2"'3'`),
    },
  );
  const svg = renderHeatmapSvg(grid, {
    title: payload,
    ariaLabel: `label "${payload}"`,
    formatCellTitle: (cell) => `${cell.date} <${payload}>`,
  });

  assert.ok(svg.startsWith('<svg '));
  assert.ok(svg.includes('role="img"'));
  assert.ok(svg.includes('aria-label="'));
  assert.ok(svg.includes('<title>'));
  assert.equal(svg.includes('<script>'), false);
  assert.ok(svg.includes('&lt;script&gt;alert(&quot;x&quot; &amp; &#39;y&#39;)&lt;/script&gt;'));
  assert.ok(svg.includes('M&lt;1&gt;&amp;&quot;2&quot;&#39;3&#39;'));
});

test('formatCacheMetrics separates primary cacheReuse from read-only cacheReadRate when cacheWrite > 0', () => {
  // Primary cacheReuse = 900 / (100 + 900 + 1000) = 0.45 (45.0%), NOT inflated 90.0%!
  // Secondary cacheReadRate = 900 / (100 + 900) = 0.90 (90.0%).
  const withWrite = formatCacheMetrics({ freshInput: 100, cacheRead: 900, cacheWrite: 1_000 });
  assert.ok(Math.abs((withWrite.cacheReuse ?? -1) - 0.45) < 1e-12);
  assert.equal(withWrite.cacheReuseLabel, '45.0%');
  assert.ok(Math.abs((withWrite.cacheReadRate ?? -1) - 0.9) < 1e-12);
  assert.equal(withWrite.cacheReadRateLabel, '90.0%');
  assert.equal(withWrite.totalPromptTokens, 2_000);

  // Zero denominator returns null and "--".
  const empty = formatCacheMetrics({ freshInput: 0, cacheRead: 0, cacheWrite: 0 });
  assert.equal(empty.cacheReuse, null);
  assert.equal(empty.cacheReuseLabel, '--');
  assert.equal(empty.cacheReadRate, null);
  assert.equal(empty.cacheReadRateLabel, '--');

  // Cold cache write only: cacheReuse = 0.0%, read-only denominator is 0 -> null / "--".
  const coldWrite = formatCacheMetrics({ freshInput: 0, cacheRead: 0, cacheWrite: 500 });
  assert.equal(coldWrite.cacheReuse, 0);
  assert.equal(coldWrite.cacheReuseLabel, '0.0%');
  assert.equal(coldWrite.cacheReadRate, null);
  assert.equal(coldWrite.cacheReadRateLabel, '--');
});
