import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  createOverviewSyncCoordinator,
  SnapshotSync,
  type OverviewDataSource,
  type TimeRangeQuery,
  type YearQuery,
} from './call-sync.ts';

interface Deferred<T> {
  promise: Promise<T>;
  resolve(value: T): void;
  reject(reason: unknown): void;
}

function deferred<T>(): Deferred<T> {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

test('SnapshotSync monotonic revisions invalidate older calls cleanly', () => {
  const sync = new SnapshotSync();
  const r1 = sync.begin();
  const r2 = sync.begin();
  assert.equal(sync.isLatest(r1), false);
  assert.equal(sync.isLatest(r2), true);
  sync.invalidate();
  assert.equal(sync.isLatest(r2), false);
  const r3 = sync.begin();
  assert.equal(sync.isLatest(r3), true);
});

test('slow req1 resolving after req2 is discarded without overwriting newer state', async () => {
  const req1 = deferred<string>();
  const req2 = deferred<string>();
  let call = 0;

  const coord = createOverviewSyncCoordinator<string, string>({
    fetchRange: () => (++call === 1 ? req1.promise : req2.promise),
    fetchYear: async () => 'year-initial',
  });

  const seenRanges: Array<string | null> = [];
  coord.subscribe((s) => seenRanges.push(s.range));

  const p1 = coord.loadRange({ startMs: 0, endMs: 1_000 });
  const p2 = coord.loadRange({ startMs: 1_000, endMs: 2_000 });

  // Newer req2 settles first and updates state.
  req2.resolve('range-v2');
  assert.equal(await p2, true);
  assert.equal(coord.snapshot().range, 'range-v2');
  assert.equal(coord.snapshot().rangeLoading, false);

  // Older slow req1 settles later and MUST be dropped silently.
  req1.resolve('range-v1-stale');
  assert.equal(await p1, false);
  assert.equal(coord.snapshot().range, 'range-v2');
  assert.equal(coord.snapshot().rangeRevision, 2);
  assert.equal(seenRanges.includes('range-v1-stale'), false);
});

test('range and year channels interleave concurrently without interfering', async () => {
  const r1 = deferred<string>();
  const r2 = deferred<string>();
  const y1 = deferred<string>();
  const y2 = deferred<string>();
  let rCall = 0;
  let yCall = 0;

  const coord = createOverviewSyncCoordinator<string, string>({
    fetchRange: (_q: TimeRangeQuery) => (++rCall === 1 ? r1.promise : r2.promise),
    fetchYear: (_q: YearQuery) => (++yCall === 1 ? y1.promise : y2.promise),
  });

  const pr1 = coord.loadRange({ startMs: 0, endMs: 60_000 });
  const py1 = coord.loadYear({ modelIds: ['claude'] });
  const pr2 = coord.loadRange({ startMs: 60_000, endMs: 120_000 });
  const py2 = coord.loadYear({ modelIds: ['gpt-5'] });

  // Interleave settlement: y2 -> r2 -> y1 (stale) -> r1 (stale)
  y2.resolve('year-gpt5');
  assert.equal(await py2, true);
  assert.equal(coord.snapshot().year, 'year-gpt5');
  assert.equal(coord.snapshot().rangeLoading, true);

  r2.resolve('range-latest');
  assert.equal(await pr2, true);
  assert.equal(coord.snapshot().range, 'range-latest');
  assert.equal(coord.snapshot().year, 'year-gpt5');

  y1.resolve('year-claude-stale');
  r1.resolve('range-stale');
  assert.equal(await py1, false);
  assert.equal(await pr1, false);

  const snap = coord.snapshot();
  assert.equal(snap.range, 'range-latest');
  assert.equal(snap.year, 'year-gpt5');
  assert.equal(snap.rangeLoading, false);
  assert.equal(snap.yearLoading, false);
});

test('single-channel failure isolates errors and preserves the other channel plus resumes after retry', async () => {
  let failRange = false;
  let failYear = false;
  let rangeSeq = 0;
  let yearSeq = 0;

  const source: OverviewDataSource<string, string> = {
    async fetchRange() {
      if (failRange) throw new Error('range timeout');
      return `range-${++rangeSeq}`;
    },
    async fetchYear() {
      if (failYear) throw new Error('year disk busy');
      return `year-${++yearSeq}`;
    },
  };

  const coord = createOverviewSyncCoordinator(source);
  const initial = await coord.loadAll({ startMs: 0, endMs: 3_600_000 });
  assert.deepEqual(initial, { rangeApplied: true, yearApplied: true });
  assert.equal(coord.snapshot().range, 'range-1');
  assert.equal(coord.snapshot().year, 'year-1');

  // Range fails -> year heatmap & error stay completely untouched, existing range stays intact.
  failRange = true;
  assert.equal(await coord.loadRange({ startMs: 0, endMs: 7_200_000 }), false);
  assert.equal(coord.snapshot().rangeError, 'range timeout');
  assert.equal(coord.snapshot().range, 'range-1');
  assert.equal(coord.snapshot().year, 'year-1');
  assert.equal(coord.snapshot().yearError, null);

  // Retry range succeeds -> clears rangeError and updates range.
  failRange = false;
  assert.equal(await coord.loadRange({ startMs: 0, endMs: 7_200_000 }), true);
  assert.equal(coord.snapshot().rangeError, null);
  assert.equal(coord.snapshot().range, 'range-2');

  // Year fails -> range data & error stay completely untouched, existing year stays intact.
  failYear = true;
  assert.equal(await coord.loadYear({}), false);
  assert.equal(coord.snapshot().yearError, 'year disk busy');
  assert.equal(coord.snapshot().year, 'year-1');
  assert.equal(coord.snapshot().range, 'range-2');
  assert.equal(coord.snapshot().rangeError, null);

  // Retry year succeeds -> recovers cleanly.
  failYear = false;
  assert.equal(await coord.loadYear({}), true);
  assert.equal(coord.snapshot().yearError, null);
  assert.equal(coord.snapshot().year, 'year-2');
});

test('invalidate cancels in-flight channel writes while allowing later loads', async () => {
  const slow = deferred<string>();
  let attempt = 0;

  const coord = createOverviewSyncCoordinator<string, string>({
    fetchRange: () => (++attempt === 1 ? slow.promise : Promise.resolve('range-fresh')),
    fetchYear: async () => 'year-ok',
  });

  const p1 = coord.loadRange({ startMs: 0, endMs: 100 });
  coord.invalidate('range');
  assert.equal(coord.snapshot().rangeLoading, false);

  slow.resolve('should-drop');
  assert.equal(await p1, false);
  assert.equal(coord.snapshot().range, null);

  assert.equal(await coord.loadRange({ startMs: 0, endMs: 200 }), true);
  assert.equal(coord.snapshot().range, 'range-fresh');
});

test('dispose silently drops in-flight resolves and rejections and rejects future loads', async () => {
  const inflightRange = deferred<string>();
  const inflightYear = deferred<string>();
  let rangeCalls = 0;

  const coord = createOverviewSyncCoordinator<string, string>({
    fetchRange: () => {
      rangeCalls += 1;
      return inflightRange.promise;
    },
    fetchYear: () => inflightYear.promise,
  });

  let notificationsAfterDispose = 0;
  let disposed = false;
  coord.subscribe(() => {
    if (disposed) notificationsAfterDispose += 1;
  });

  const pRange = coord.loadRange({ startMs: 0, endMs: 1_000 });
  const pYear = coord.loadYear({});

  disposed = true;
  coord.dispose();
  assert.equal(coord.snapshot().disposed, true);
  assert.equal(coord.snapshot().rangeLoading, false);
  assert.equal(coord.snapshot().yearLoading, false);

  // Both resolve and rejection settling after dispose must be completely silent no-ops.
  inflightRange.resolve('late-range');
  inflightYear.reject(new Error('late-year-error'));

  assert.equal(await pRange, false);
  assert.equal(await pYear, false);
  assert.equal(coord.snapshot().range, null);
  assert.equal(coord.snapshot().year, null);
  assert.equal(coord.snapshot().yearError, null);
  assert.equal(notificationsAfterDispose, 0);

  // Subsequent load after dispose must not invoke source at all.
  const callsBefore = rangeCalls;
  assert.equal(await coord.loadRange({ startMs: 0, endMs: 2_000 }), false);
  assert.equal(rangeCalls, callsBefore);
});
