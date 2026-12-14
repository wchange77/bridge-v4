import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { createOverviewSyncCoordinator } from './call-sync.ts';
import { requireDiffWindow } from './diff-index.ts';
import {
  formatBaselineHunkPreview,
  formatReviewFileLabel,
  planUnstagePaths,
  resolveSummaryRawPath,
  ReviewSessionController,
} from './diff-navigation.ts';
import { reviewDiffFile } from './diff-patch.ts';
import { renderHeatmapElement } from './home-dom.ts';
import { buildHeatmapGrid } from './heatmap.ts';
import { CUSTOM_REVIEW_PRESET } from './home-logic.ts';
import type { ReviewTransport } from './review-session.ts';
import {
  buildTelemetryOverviewArgs,
  buildTelemetryViewModel,
  buildTelemetryYearArgs,
  formatHandoverCopyToast,
  formatReviewSessionStatus,
  mapDailyRollupInputs,
  nextLocalMidnightMs,
  parseOverviewTimeQuery,
  prepareReviewSubmit,
  readTelemetryOverview,
  REVIEW_BASE_DEFERRED_NOTICE,
  telemetryPresetRange,
  type TelemetryOverviewResponse,
} from './ui-wiring.ts';

const SRC_DIR = fileURLToPath(new URL('./', import.meta.url));
const DESKTOP_DIR = fileURLToPath(new URL('../', import.meta.url));

function sampleTelemetryResponse(overrides: Partial<TelemetryOverviewResponse> = {}): TelemetryOverviewResponse {
  return {
    degraded: false,
    dropped_events: 0,
    range: {
      total_calls: 12,
      completed_calls: 10,
      error_calls: 1,
      cancelled_calls: 1,
      fresh_input_tokens: 1_000,
      cache_read_tokens: 9_000,
      cache_write_tokens: 10_000,
      output_tokens: 2_000,
      total_tokens: 22_000,
      total_cost_usd: 0.42,
      cache_reuse: 0.45,
      cache_read_rate: 0.9,
    },
    daily_rollup: [
      {
        local_day: '2026-12-07',
        calls: 4,
        fresh_input_tokens: 400,
        cache_read_tokens: 3_600,
        cache_write_tokens: 4_000,
        output_tokens: 800,
        total_tokens: 8_800,
        total_cost_usd: 0.17,
      },
      {
        local_day: '2026-12-06',
        calls: 8,
        fresh_input_tokens: 600,
        cache_read_tokens: 5_400,
        cache_write_tokens: 6_000,
        output_tokens: 1_200,
        total_tokens: 13_200,
        total_cost_usd: 0.25,
      },
    ],
    ...overrides,
  };
}

test('TelemetryOverviewResponse maps to DailyRollupInput and handles populated, empty, non-Tauri, and degraded states', () => {
  const res = sampleTelemetryResponse();
  const mapped = mapDailyRollupInputs(res);
  assert.equal(mapped.length, 2);
  assert.deepEqual(mapped[0], {
    localDay: '2026-12-07',
    calls: 4,
    tokens: 8_800,
    freshInputTokens: 400,
    cacheReadTokens: 3_600,
    cacheWriteTokens: 4_000,
    outputTokens: 800,
  });

  const endMs = Date.UTC(2026, 11, 7, 12, 0, 0);
  const vm = buildTelemetryViewModel(
    { range: res, year: res },
    {
      native: true,
      rangeLoading: false,
      rangeError: null,
      endMs,
      tzOffsetMinutes: 480,
      rangeLabel: '近 7 天',
      rangeMatchesQuery: true,
    },
  );
  assert.equal(vm.empty, false);
  assert.equal(vm.cacheMetrics.cacheReuseLabel, '45.0%');
  assert.equal(vm.cacheMetrics.cacheReadRateLabel, '90.0%');
  assert.equal(vm.costText, '$0.42');
  assert.equal(vm.degradedText, '');
  assert.equal(vm.grid.days, 365);
  assert.equal(vm.grid.cells.find((c) => c.date === '2026-12-07')?.tokens, 8_800);

  // Range failure with populated year response MUST NOT fill range KPIs from annual totals; heatmap still renders.
  const yearOnly = sampleTelemetryResponse({
    range: {
      ...res.range,
      total_calls: 999,
      total_tokens: 9_999_000,
      total_cost_usd: 99.99,
    },
  });
  const rangeFailedVm = buildTelemetryViewModel(
    { range: res, year: yearOnly },
    {
      native: true,
      rangeLoading: false,
      rangeError: 'IPC timeout',
      endMs,
      tzOffsetMinutes: 480,
      rangeLabel: '昨天',
      rangeMatchesQuery: false,
    },
  );
  assert.equal(rangeFailedVm.tokensText, '--');
  assert.equal(rangeFailedVm.costText, '--');
  assert.equal(rangeFailedVm.callsText, '读取失败');
  assert.ok(rangeFailedVm.statusText.includes('昨天') && rangeFailedVm.statusText.includes('IPC timeout'));
  assert.equal(rangeFailedVm.grid.cells.find((c) => c.date === '2026-12-07')?.tokens, 8_800);

  // Filter switch in flight (`rangeMatchesQuery: false`) MUST NOT pair new label with previous range KPI values.
  const switchingVm = buildTelemetryViewModel(
    { range: res, year: yearOnly },
    {
      native: true,
      rangeLoading: true,
      rangeError: null,
      endMs,
      tzOffsetMinutes: 480,
      rangeLabel: '今天',
      rangeMatchesQuery: false,
    },
  );
  assert.equal(switchingVm.tokensText, '…');
  assert.equal(switchingVm.callsText, '加载中…');
  assert.equal(switchingVm.costText, '…');
  assert.ok(switchingVm.statusText.includes('今天'));

  // Degraded ledger + dropped chunks surfaces clear warning text.
  const degRes = sampleTelemetryResponse({ degraded: true, dropped_events: 5 });
  const degVm = buildTelemetryViewModel(
    { range: degRes, year: degRes },
    {
      native: true,
      rangeLoading: false,
      rangeError: null,
      endMs,
      tzOffsetMinutes: 480,
      rangeLabel: '今天',
      rangeMatchesQuery: true,
    },
  );
  assert.ok(degVm.degradedText.includes('降级'));
  assert.ok(degVm.degradedText.includes('5'));

  // Non-Tauri / empty state produces all-zero level-0 neutral gray 365-day grid without throwing.
  const nonNativeVm = buildTelemetryViewModel(
    { range: null, year: null },
    {
      native: false,
      rangeLoading: false,
      rangeError: null,
      endMs,
      tzOffsetMinutes: 480,
      rangeLabel: '近 7 天',
    },
  );
  assert.equal(nonNativeVm.empty, true);
  assert.ok(nonNativeVm.statusText.includes('只在桌面端'));
  assert.equal(nonNativeVm.grid.cells.length, 365);
  assert.ok(nonNativeVm.grid.cells.every((c) => c.level === 0 && c.tokens === 0));
});

test('calls-only telemetry keeps independent queries usable and marks missing tokens and cost', async () => {
  const endMs = Date.UTC(2026, 11, 7, 12);
  const response = {
    degraded: false, dropped_events: 0, usage_available: false, cost_available: false,
    range: { total_calls: 4, completed_calls: 3, error_calls: 1, cancelled_calls: 0 },
    daily_rollup: [{ local_day: '2026-12-07', calls: 4 }],
  };
  const options = { native: true, rangeLoading: false, rangeError: null, endMs, tzOffsetMinutes: 480, rangeLabel: '今天' };
  const range = await readTelemetryOverview(async () => ({ ...response, daily_rollup: [null] }), 'range');
  const year = await readTelemetryOverview(async () => ({ ...response, range: null }), 'year');
  const view = buildTelemetryViewModel({ range, year }, options);
  assert.equal(view.tokensText, '缺数据');
  assert.equal(view.costText, '缺数据');
  assert.equal(view.callsText, '4 次 · 失败 1');
  assert.equal(view.heatmapAvailable, true);
  assert.equal(view.grid.metric, 'calls');
  assert.equal(view.grid.totalCalls, 4);
  assert.equal(view.grid.cells.find(cell => cell.date === '2026-12-07')?.level, 4);

  const coord = createOverviewSyncCoordinator({
    fetchRange: () => readTelemetryOverview(async () => response, 'range'),
    fetchYear: () => readTelemetryOverview(async () => ({ ...response,
      daily_rollup: [{ local_day: '2026-02-30', calls: 4 }],
    }), 'year'),
  });
  assert.deepEqual(await coord.loadAll({ startMs: endMs - 1000, endMs }), { rangeApplied: true, yearApplied: false });
  const { yearError } = coord.snapshot();
  const degraded = buildTelemetryViewModel({ range, year }, { ...options, yearError });
  assert.equal(degraded.heatmapAvailable, false);
  assert.equal(degraded.callsText, view.callsText);
  assert.match(degraded.degradedText, /年度热力图暂不可用/);
  await assert.rejects(() => readTelemetryOverview(async () => null, 'range'), /观测暂不可用/);
  await assert.rejects(() => readTelemetryOverview(() => { throw new Error('IPC not installed'); }, 'year'), /热力图暂不可用/);
});

test('unavailable or incomplete Git and review responses leave review controls disabled', async () => {
  assert.throws(() => requireDiffWindow(null, 0, 10), /差异暂不可用/);
  const window = { hash: 'fixture', total_lines: 1, start: 0, lines: [{ kind: 'add', text: '+one' }] };
  assert.equal(requireDiffWindow(window, 0, 10), window);
  assert.throws(() => requireDiffWindow({ ...window, lines: [] }, 0, 10), /差异暂不可用/);
  let failed = false;
  const transport: ReviewTransport = {
    async getReview() {
      if (failed) throw new Error('backend unavailable');
      return { workspace: 'fixture', rev: 1 } as Awaited<ReturnType<ReviewTransport['getReview']>>;
    },
    async getReviewFile() { throw new Error('missing'); },
    async setReviewBase() { throw new Error('unavailable'); },
    async writeFile() { throw new Error('unavailable'); },
  };
  const review = new ReviewSessionController(transport);
  assert.equal(await review.refreshSummary(), false);
  failed = true;
  assert.equal(await review.refreshSummary(), false);
  const view = formatReviewSessionStatus(review.snapshot());
  assert.equal(view.degraded, true);
  assert.equal(view.hunkActionsDisabled, true);
  assert.equal(view.navDisabled, true);
  assert.equal((await review.acceptHunkAt()).ok, false);
});

test('natural-language time query parses ranges cleanly and drives OverviewSyncCoordinator telemetry_overview IPC', async () => {
  const now = new Date(2026, 11, 7, 15, 30, 0);
  const q7 = parseOverviewTimeQuery('近7天', now);
  assert.equal(q7.ok, true);
  if (q7.ok) {
    assert.equal(q7.endMs - q7.startMs, 7 * 24 * 60 * 60_000);
  }

  const qRange = parseOverviewTimeQuery('2026-12-01 ~ 2026-12-07', now);
  assert.equal(qRange.ok, true);
  if (qRange.ok) {
    assert.ok(qRange.startMs < qRange.endMs);
  }

  // Rejects impossible calendar date and inverted range.
  assert.equal(parseOverviewTimeQuery('2026-02-30 ~ 2026-03-01', now).ok, false);
  assert.equal(parseOverviewTimeQuery('2026-12-07 ~ 2026-12-01', now).ok, false);
  assert.equal(parseOverviewTimeQuery('   ', now).ok, false);

  // Preset helper produces exact ordered range.
  const today = telemetryPresetRange('today', now);
  assert.ok(today.startMs < today.endMs);

  // Annual year args always span 365 days ending at endMs (strictly start_ms < end_ms, decoupled from range filter).
  const yearArgs = buildTelemetryYearArgs(now.getTime(), 480, 365);
  assert.equal(yearArgs.end_ms - yearArgs.start_ms, 365 * 24 * 60 * 60_000);
  assert.ok(yearArgs.start_ms < yearArgs.end_ms);
  assert.equal(yearArgs.year_days, 365);

  // Historical range filter ('昨天') with independent telemetryYearEndMs preserves today's 2026-12-07 cell in heatmap.
  const sampleRes = sampleTelemetryResponse();
  const yesterdayVm = buildTelemetryViewModel(
    { range: sampleRes, year: sampleRes },
    {
      native: true,
      rangeLoading: false,
      rangeError: null,
      endMs: Date.UTC(2026, 11, 7, 12, 0, 0),
      tzOffsetMinutes: 480,
      rangeLabel: '昨天',
      rangeMatchesQuery: true,
    },
  );
  assert.equal(yesterdayVm.grid.endDate, '2026-12-07');
  assert.equal(yesterdayVm.grid.cells.find((c) => c.date === '2026-12-07')?.tokens, 8_800);

  // DST spring-forward (23h) and fall-back (25h) civil day boundaries in America/New_York.
  const moduleUrl = new URL('./ui-wiring.ts', import.meta.url).href;
  const dstProbe = execFileSync(
    process.execPath,
    [
      '--input-type=module',
      '-e',
      `import { parseOverviewTimeQuery, nextLocalMidnightMs } from ${JSON.stringify(moduleUrl)};
       const springNow = new Date(2026, 2, 9, 12, 0, 0);
       const fallNow = new Date(2026, 10, 2, 12, 0, 0);
       const ySpring = parseOverviewTimeQuery('昨天', springNow);
       const yFall = parseOverviewTimeQuery('昨天', fallNow);
       const rSpring = parseOverviewTimeQuery('2026-03-08 ~ 2026-03-08', springNow);
       const rFall = parseOverviewTimeQuery('2026-11-01 ~ 2026-11-01', fallNow);
       const mSpring = nextLocalMidnightMs(new Date(2026, 2, 8, 0, 0, 0).getTime()) - new Date(2026, 2, 8, 0, 0, 0).getTime();
       const mFall = nextLocalMidnightMs(new Date(2026, 10, 1, 0, 0, 0).getTime()) - new Date(2026, 10, 1, 0, 0, 0).getTime();
       console.log(JSON.stringify({
         ySpringHours: (ySpring.endMs - ySpring.startMs) / 3600000,
         yFallHours: (yFall.endMs - yFall.startMs) / 3600000,
         rSpringHours: (rSpring.endMs - rSpring.startMs) / 3600000,
         rFallHours: (rFall.endMs - rFall.startMs) / 3600000,
         mSpringHours: mSpring / 3600000,
         mFallHours: mFall / 3600000,
       }));`,
    ],
    { env: { ...process.env, TZ: 'America/New_York' }, encoding: 'utf8' },
  );
  const dstHours = JSON.parse(dstProbe.trim()) as Record<string, number>;
  assert.equal(dstHours.ySpringHours, 23);
  assert.equal(dstHours.yFallHours, 25);
  assert.equal(dstHours.rSpringHours, 23);
  assert.equal(dstHours.rFallHours, 25);
  assert.equal(dstHours.mSpringHours, 23);
  assert.equal(dstHours.mFallHours, 25);
  assert.equal(typeof nextLocalMidnightMs, 'function');

  // End-to-end OverviewSyncCoordinator invocation with exact snake_case IPC args.
  const invoked: Array<{ cmd: string; args: Record<string, unknown> }> = [];
  const coord = createOverviewSyncCoordinator<TelemetryOverviewResponse, TelemetryOverviewResponse>({
    async fetchRange(query) {
      const args = buildTelemetryOverviewArgs(query.startMs, query.endMs, 480, 365);
      invoked.push({ cmd: 'telemetry_overview', args: args as unknown as Record<string, unknown> });
      return sampleTelemetryResponse();
    },
    async fetchYear(query) {
      const endMs = query.endMs ?? now.getTime();
      const args = buildTelemetryYearArgs(endMs, 480, 365);
      invoked.push({ cmd: 'telemetry_overview', args: args as unknown as Record<string, unknown> });
      return sampleTelemetryResponse();
    },
  });

  assert.equal(q7.ok, true);
  if (q7.ok) {
    const applied = await coord.loadRange({ startMs: q7.startMs, endMs: q7.endMs });
    assert.equal(applied, true);
  }
  assert.equal(invoked.length, 1);
  assert.equal(invoked[0]!.cmd, 'telemetry_overview');
  assert.deepEqual(Object.keys(invoked[0]!.args).sort(), [
    'end_ms',
    'start_ms',
    'tz_offset_minutes',
    'year_days',
  ]);
  assert.equal(invoked[0]!.args.tz_offset_minutes, 480);
  assert.equal(invoked[0]!.args.year_days, 365);
});

test('ReviewSessionController and diff-navigation helpers work end-to-end with pure in-memory ReviewTransport (backend IPC deferred to S4)', async () => {
  assert.ok(REVIEW_BASE_DEFERRED_NOTICE.includes('S4'));
  const calls: Array<{ op: string; args: unknown[] }> = [];
  const transport: ReviewTransport = {
    async getReview() {
      calls.push({ op: 'getReview', args: [] });
      return {
        workspace: 'ws-main',
        rev: 3,
        availability: 'available',
        files: [
          {
            path: 'src/a.ts',
            kind: 'update',
            added: 1,
            removed: 1,
            binary: false,
            sha256: 'sha-disk-1',
            base_sha256: 'sha-base-1',
          },
          {
            path: 'src/new.ts',
            kind: 'add',
            added: 4,
            removed: 0,
            binary: false,
            sha256: 'sha-new-1',
            base_sha256: 'absent',
          },
        ],
        headDrifted: true,
      };
    },
    async getReviewFile(path) {
      calls.push({ op: 'getReviewFile', args: [path] });
      return {
        baseExists: true,
        exists: true,
        binary: false,
        truncated: false,
        baseText: 'one\nold\nthree\n',
        text: 'one\nnew\nthree\n',
        baseSha256: 'sha-base-1',
        sha256: 'sha-disk-1',
      };
    },
    async setReviewBase(path, baseText, expectedBaseSha) {
      calls.push({ op: 'setReviewBase', args: [path, baseText, expectedBaseSha] });
      return {
        review: {
          workspace: 'ws-main',
          rev: 4,
          availability: 'available',
          files: [],
          headDrifted: false,
        },
        baseSha256: 'sha-base-2',
      };
    },
    async writeFile(path, text, expectedSha) {
      calls.push({ op: 'writeFile', args: [path, text, expectedSha] });
      return {
        sha256: 'sha-disk-2',
        baselineAdvanced: false,
      };
    },
    async unstagePaths(paths) {
      calls.push({ op: 'unstagePaths', args: [[...paths]] });
      return {
        workspace: 'ws-main',
        rev: 7,
        availability: 'available',
        files: [],
        headDrifted: false,
      };
    },
  };

  const ctrl = new ReviewSessionController(transport);

  assert.equal(await ctrl.refreshSummary(), true);
  assert.equal(ctrl.snapshot().rev, 3);
  assert.equal(ctrl.snapshot().summary?.headDrifted, true);
  assert.equal(ctrl.snapshot().summary?.files[0]?.sha256, 'sha-disk-1');
  assert.equal(ctrl.snapshot().summary?.files[0]?.base_sha256, 'sha-base-1');
  assert.equal(ctrl.snapshot().summary?.files[1]?.base_sha256, 'absent');

  assert.equal(await ctrl.openFile('src/a.ts'), true);
  assert.equal(ctrl.snapshot().activeDetail?.baseExists, true);
  assert.equal(ctrl.snapshot().activeDetail?.baseSha256, 'sha-base-1');
  assert.equal(ctrl.snapshot().mode, 'interactive');
  assert.ok(formatReviewSessionStatus(ctrl.snapshot()).text.includes('HEAD 已漂移'));
  assert.ok(formatReviewSessionStatus(ctrl.snapshot()).text.includes('第 1 / 1 块'));

  // Accept single hunk -> invokes setReviewBase with CAS expectedBaseSha and updates baseSha256.
  const accepted = await ctrl.acceptHunkAt(0);
  assert.equal(accepted.ok, true);
  assert.equal(accepted.rev, 4);
  assert.equal(ctrl.snapshot().activeDetail?.baseSha256, 'sha-base-2');

  // Re-open and reject single hunk -> invokes writeFile with CAS expectedSha.
  await ctrl.openFile('src/a.ts');
  const rejected = await ctrl.rejectHunkAt(0);
  assert.equal(rejected.ok, true);

  // Applying a summary with rejectReceipts surfaces the receipt count safely.
  assert.equal(
    ctrl.applySummary({
      workspace: 'ws-main',
      rev: 6,
      availability: 'available',
      files: [],
      headDrifted: false,
      rejectReceipts: [
        {
          originalPath: 'src/a.ts',
          action: 'restored',
          previousDiskSha256: 'sha-disk-1',
          backupPath: null,
          restoredBaseSha256: 'sha-base-1',
        },
        {
          originalPath: 'src/new.ts',
          action: 'removed',
          previousDiskSha256: 'sha-new-1',
          backupPath: null,
          restoredBaseSha256: 'absent',
        },
      ],
    }),
    true,
  );
  assert.ok(formatReviewSessionStatus(ctrl.snapshot()).text.includes('2 条打回隔离回执'));

  // Unstage renamed file -> planUnstagePaths dedups [oldPath, newPath] and invokes unstagePaths.
  assert.deepEqual(
    planUnstagePaths({ change: 'renamed', fromPath: 'src/old.ts', path: 'src/new.ts' }),
    ['src/old.ts', 'src/new.ts'],
  );
  const unstaged = await ctrl.unstageFile({ change: 'renamed', fromPath: 'src/old.ts', path: 'src/new.ts' });
  assert.equal(unstaged.ok, true);
  assert.equal(ctrl.snapshot().rev, 7);

  assert.deepEqual(calls[0], { op: 'getReview', args: [] });
  assert.deepEqual(calls[1], { op: 'getReviewFile', args: ['src/a.ts'] });
  assert.deepEqual(calls[2], { op: 'setReviewBase', args: ['src/a.ts', 'one\nnew\nthree\n', 'sha-base-1'] });
  assert.deepEqual(calls[4], { op: 'writeFile', args: ['src/a.ts', 'one\nold\nthree\n', 'sha-disk-1'] });
  assert.deepEqual(calls[5], { op: 'unstagePaths', args: [['src/old.ts', 'src/new.ts']] });

  // Raw path matching rejects Git-escaped/truncated display names while matching raw Unicode paths cleanly.
  const summaryFiles = [
    { path: 'docs/中文路径.md', kind: 'update' as const, added: 3, removed: 1, binary: false },
  ];
  assert.equal(formatReviewFileLabel(summaryFiles[0]!), 'docs/中文路径.md (+3/-1)');
  assert.equal(resolveSummaryRawPath(summaryFiles, 'docs/中文路径.md'), 'docs/中文路径.md');
  const escaped = `"docs/${String.fromCharCode(92)}344${String.fromCharCode(92)}270.md"`;
  assert.equal(resolveSummaryRawPath(summaryFiles, escaped), null);

  // Baseline hunk preview renders directly from the selected baseline DiffFile hunk.
  const sampleDiff = reviewDiffFile(
    { path: 'docs/中文路径.md', kind: 'update', added: 2, removed: 2, binary: false },
    {
      baseExists: true,
      exists: true,
      binary: false,
      truncated: false,
      baseText: 'old-0\nc1\nc2\nc3\nc4\nc5\nc6\nc7\nc8\nold-1\n',
      text: 'new-0\nc1\nc2\nc3\nc4\nc5\nc6\nc7\nc8\nnew-1\n',
    },
  );
  const previewSecond = formatBaselineHunkPreview(sampleDiff, 1);
  assert.ok(previewSecond.includes('[基线审阅块 2 / 2] docs/中文路径.md'));
  assert.ok(previewSecond.includes('-old-1') && previewSecond.includes('+new-1'));
  assert.equal(previewSecond.includes('old-0'), false);
});

test('prepareReviewSubmit enforces reviewNoteFor direction guard and formatHandoverCopyToast handles clipboard fallback', () => {
  // 1) Selecting ✓ approve preset then clicking rework -> blocked.
  const badRework = prepareReviewSubmit('rework', {
    selected: '✓ 实现与验收均通过',
    customText: '',
  });
  assert.equal(badRework.ok, false);

  // 2) Selecting ✕ reject preset then clicking pass -> blocked (focus select).
  const badPass = prepareReviewSubmit('pass', {
    selected: '✕ 需补充边界测试与修正',
    customText: '',
  });
  assert.equal(badPass.ok, false);
  if (!badPass.ok) assert.equal(badPass.focus, 'select');

  // 3) Empty __custom__ on rework in drawer -> blocked; non-empty custom text -> allowed with note.
  const emptyRework = prepareReviewSubmit('rework', {
    selected: CUSTOM_REVIEW_PRESET,
    customText: '   ',
  }, { fromDrawer: true });
  assert.equal(emptyRework.ok, false);

  const customRework = prepareReviewSubmit('rework', {
    selected: CUSTOM_REVIEW_PRESET,
    customText: '补齐空字符串用例',
  }, { fromDrawer: true });
  assert.deepEqual(customRework, {
    ok: true,
    verdict: 'fail',
    note: '补齐空字符串用例',
    clearDraft: false,
  });

  // 4) ✕ preset + custom supplement concatenates cleanly on rework.
  const comboRework = prepareReviewSubmit('rework', {
    selected: '✕ 需补充边界测试与修正',
    customText: '含中文路径',
  }, { fromDrawer: true });
  assert.deepEqual(comboRework, {
    ok: true,
    verdict: 'fail',
    note: '✕ 需补充边界测试与修正（含中文路径）',
    clearDraft: false,
  });

  // 5) Pass force-strips rework note and signals clearDraft=true.
  const cleanPass = prepareReviewSubmit('pass', {
    selected: CUSTOM_REVIEW_PRESET,
    customText: '残留改动草稿',
  }, { fromDrawer: true });
  assert.deepEqual(cleanPass, {
    ok: true,
    verdict: 'pass',
    note: null,
    clearDraft: true,
  });

  // 6) Hot handover copy toast messages (copied vs clipboard unavailable).
  const t1 = formatHandoverCopyToast(
    { work_id: 'w1', prompt: '...', omitted_middle: 14, canonical_project_key: 'proj' },
    true,
  );
  assert.ok(t1.includes('已复制交接包') && t1.includes('14'));
  const t2 = formatHandoverCopyToast(
    { work_id: 'w1', prompt: '...', omitted_middle: 0, canonical_project_key: 'proj' },
    false,
  );
  assert.ok(t2.includes('剪贴板不可用'));
});

test('static security & A11y guard: zero string-to-DOM sinks in modified TS and all index.html aria/for IDs resolve', () => {
  const forbiddenSinks = [
    'inner' + 'HTML',
    'outer' + 'HTML',
    'insertAdjacent' + 'HTML',
    'document.' + 'write',
    'document.' + 'writeln',
  ];
  const checkedFiles = [
    'home.ts',
    'home-dom.ts',
    'home-logic.ts',
    'diff-navigation.ts',
    'ui-wiring.ts',
    'call-sync.ts',
    'heatmap.ts',
    'review-session.ts',
    'hunks.ts',
    'diff-patch.ts',
    'overview-time.ts',
  ];
  const deferredCmdPrefix = ['review', 'base', ''].join('_');
  for (const name of checkedFiles) {
    const src = readFileSync(join(SRC_DIR, name), 'utf8');
    for (const sink of forbiddenSinks) {
      assert.equal(src.includes(sink), false, `forbidden DOM sink "${sink}" found in ${name}`);
    }
    assert.equal(
      /\b(?:https?|file):\/\//i.test(src),
      false,
      `forbidden URL literal found in production file ${name}`,
    );
    assert.equal(
      src.includes(deferredCmdPrefix),
      false,
      `deferred S4 IPC command prefix found in ${name}`,
    );
  }
  const mainSrc = readFileSync(join(SRC_DIR, 'main.ts'), 'utf8');
  for (const sink of forbiddenSinks) {
    assert.equal(mainSrc.includes(sink), false, `forbidden DOM sink "${sink}" found in main.ts`);
  }
  assert.equal(mainSrc.includes(deferredCmdPrefix), false, 'deferred S4 IPC command prefix found in main.ts');
  assert.equal(mainSrc.includes('attachReviewBase('), false, 'main.ts must not attach S4 review-base backend IPC');
  assert.ok(mainSrc.includes('approveConfirmPlan(') && mainSrc.includes('confirmModalStep('));
  const fixtureSrc = readFileSync(join(DESKTOP_DIR, 'scripts', 'e2e-fixture.mjs'), 'utf8');
  assert.equal(
    fixtureSrc.includes(deferredCmdPrefix),
    false,
    'deferred S4 IPC command prefix found in e2e-fixture.mjs',
  );

  // Verify every ID referenced by aria-labelledby / aria-describedby / aria-controls / for in desktop/index.html exists.
  const html = readFileSync(join(DESKTOP_DIR, 'index.html'), 'utf8');
  const ids = new Set<string>();
  for (const m of html.matchAll(/\bid="([^"]+)"/g)) {
    ids.add(m[1]!);
  }
  const missingRefs: string[] = [];
  for (const m of html.matchAll(/\b(aria-labelledby|aria-describedby|aria-controls|for)="([^"]+)"/g)) {
    const attr = m[1]!;
    const refs = attr === 'for' ? [m[2]!.trim()] : m[2]!.trim().split(/\s+/);
    for (const refId of refs) {
      if (refId && !ids.has(refId)) {
        missingRefs.push(`${attr}="${refId}"`);
      }
    }
  }
  assert.deepEqual(missingRefs, [], `broken aria/label ID references in index.html: ${missingRefs.join(', ')}`);

  // Verify all new telemetry, review-preset, approval-plan, and diff-review controls exist in index.html.
  for (const requiredId of [
    'home-telemetry-box',
    'home-telemetry-title',
    'home-telemetry-today',
    'home-telemetry-7d',
    'home-telemetry-30d',
    'home-telemetry-form',
    'home-telemetry-query',
    'home-telemetry-query-hint',
    'home-telemetry-apply',
    'home-telemetry-cache-reuse',
    'home-telemetry-cache-read',
    'home-telemetry-heatmap',
    'home-review-preset',
    'diff-review-bar',
    'diff-review-files',
    'diff-review-ignore-ws',
    'diff-review-prev-hunk',
    'diff-review-next-hunk',
    'diff-review-accept-hunk',
    'diff-review-reject-hunk',
    'diff-review-status',
    'diff-review-preview',
    'approve-alternate',
    'approval-error',
  ]) {
    assert.ok(ids.has(requiredId), `expected #${requiredId} to exist in desktop/index.html`);
  }
});

test('renderHeatmapElement builds 365-day SVG strictly via createElementNS + setAttribute + textContent', () => {
  interface FakeEl {
    ns: string;
    tag: string;
    attrs: Record<string, string>;
    textContent: string;
    children: FakeEl[];
    setAttribute(k: string, v: string): void;
    append(...nodes: FakeEl[]): void;
  }
  const createdNs = new Set<string>();
  const makeEl = (ns: string, tag: string): FakeEl => {
    createdNs.add(ns);
    const el: FakeEl = {
      ns,
      tag,
      attrs: {},
      textContent: '',
      children: [],
      setAttribute(k, v) {
        this.attrs[k] = v;
      },
      append(...nodes) {
        this.children.push(...nodes);
      },
    };
    return el;
  };
  const prevDoc = (globalThis as Record<string, unknown>).document;
  (globalThis as Record<string, unknown>).document = {
    getElementById: () => null,
    querySelector: () => null,
    createElementNS: makeEl,
  };
  try {
    const grid = buildHeatmapGrid([], { endLocalDay: '2026-12-07' });
    const svg = renderHeatmapElement(grid, { title: '测试 <热力图>' }) as unknown as FakeEl;
    assert.equal(svg.tag, 'svg');
    assert.equal(svg.attrs.role, 'img');
    assert.equal(svg.attrs['aria-label'], '测试 <热力图>');
    assert.equal(createdNs.size, 1);
    const cellsGroup = svg.children.find((c) => c.tag === 'g' && c.attrs.class === 'home-heatmap-cells');
    assert.ok(cellsGroup);
    assert.equal(cellsGroup.children.length, 365);
    assert.ok(cellsGroup.children.every((r) => r.tag === 'rect' && r.attrs['data-level'] === '0'));
    const callGrid = buildHeatmapGrid([{ localDay: '2026-12-07', calls: 4 }], {
      endLocalDay: '2026-12-07', metric: 'calls',
    });
    const callSvg = renderHeatmapElement(callGrid) as unknown as FakeEl;
    const active = callSvg.children.find(c => c.attrs.class === 'home-heatmap-cells')?.children.at(-1);
    assert.equal(active?.attrs['data-calls'], '4');
    assert.match(active?.children[0]?.textContent ?? '', /4 次调用/);
  } finally {
    if (prevDoc === undefined) delete (globalThis as Record<string, unknown>).document;
    else (globalThis as Record<string, unknown>).document = prevDoc;
  }
});
