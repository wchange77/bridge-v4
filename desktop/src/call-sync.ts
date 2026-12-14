// Adapted from cursor-byok-next (MIT License, Copyright (c) 2026 sandogeek).
// Monotonic SnapshotSync revision guard and dual-channel (range + year) overview coordinator
// with independent error isolation and disposal safety.

import { SnapshotSync } from './overview-time.ts';

export { SnapshotSync };

export interface TimeRangeQuery {
  readonly startMs: number;
  readonly endMs: number;
  readonly modelIds?: readonly string[];
}

export interface YearQuery {
  readonly endMs?: number;
  readonly modelIds?: readonly string[];
}

export interface OverviewDataSource<TRange, TYear> {
  fetchRange(query: TimeRangeQuery): Promise<TRange>;
  fetchYear(query: YearQuery): Promise<TYear>;
}

export interface OverviewSyncState<TRange, TYear> {
  readonly range: TRange | null;
  readonly rangeLoading: boolean;
  readonly rangeError: string | null;
  readonly rangeRevision: number;
  readonly year: TYear | null;
  readonly yearLoading: boolean;
  readonly yearError: string | null;
  readonly yearRevision: number;
  readonly disposed: boolean;
}

export type SyncChannel = 'all' | 'range' | 'year';

export type OverviewSyncListener<TRange, TYear> = (
  state: Readonly<OverviewSyncState<TRange, TYear>>,
) => void;

function errorText(cause: unknown): string {
  if (cause instanceof Error) return cause.message || cause.name;
  return String(cause);
}

/**
 * Coordinates independent `loadRange` and `loadYear` async queries:
 * - Each channel has its own monotonic `SnapshotSync`, discarding stale out-of-order responses.
 * - Errors in `range` never wipe or overwrite `year` (and vice versa).
 * - `invalidate()` and `dispose()` guarantee late settling promises never mutate state.
 */
export class OverviewSyncCoordinator<TRange, TYear> {
  private readonly source: OverviewDataSource<TRange, TYear>;
  private readonly rangeSync = new SnapshotSync();
  private readonly yearSync = new SnapshotSync();
  private readonly listeners = new Set<OverviewSyncListener<TRange, TYear>>();

  private state: OverviewSyncState<TRange, TYear> = {
    range: null,
    rangeLoading: false,
    rangeError: null,
    rangeRevision: 0,
    year: null,
    yearLoading: false,
    yearError: null,
    yearRevision: 0,
    disposed: false,
  };

  constructor(source: OverviewDataSource<TRange, TYear>) {
    this.source = source;
  }

  snapshot(): Readonly<OverviewSyncState<TRange, TYear>> {
    return { ...this.state };
  }

  subscribe(listener: OverviewSyncListener<TRange, TYear>): () => void {
    if (this.state.disposed) return () => undefined;
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  private update(patch: Partial<OverviewSyncState<TRange, TYear>>): void {
    this.state = { ...this.state, ...patch };
    const snap = this.snapshot();
    for (const listener of this.listeners) {
      listener(snap);
    }
  }

  /**
   * Loads the fine-grained time-range overview.
   * Returns `true` only if this response was the latest revision and applied to state.
   */
  async loadRange(query: TimeRangeQuery): Promise<boolean> {
    if (this.state.disposed) return false;
    const revision = this.rangeSync.begin();
    this.update({ rangeLoading: true, rangeError: null });
    try {
      const next = await this.source.fetchRange(query);
      if (this.state.disposed || !this.rangeSync.isLatest(revision)) {
        return false;
      }
      this.update({
        range: next,
        rangeLoading: false,
        rangeError: null,
        rangeRevision: revision,
      });
      return true;
    } catch (cause: unknown) {
      if (this.state.disposed || !this.rangeSync.isLatest(revision)) {
        return false;
      }
      this.update({
        rangeLoading: false,
        rangeError: errorText(cause),
        rangeRevision: revision,
      });
      return false;
    }
  }

  /**
   * Loads the 365-day annual heatmap series independently of `loadRange`.
   * Returns `true` only if this response was the latest revision and applied to state.
   */
  async loadYear(query: YearQuery = {}): Promise<boolean> {
    if (this.state.disposed) return false;
    const revision = this.yearSync.begin();
    this.update({ yearLoading: true, yearError: null });
    try {
      const next = await this.source.fetchYear(query);
      if (this.state.disposed || !this.yearSync.isLatest(revision)) {
        return false;
      }
      this.update({
        year: next,
        yearLoading: false,
        yearError: null,
        yearRevision: revision,
      });
      return true;
    } catch (cause: unknown) {
      if (this.state.disposed || !this.yearSync.isLatest(revision)) {
        return false;
      }
      this.update({
        yearLoading: false,
        yearError: errorText(cause),
        yearRevision: revision,
      });
      return false;
    }
  }

  /** Loads both channels concurrently while preserving independent error/staleness isolation. */
  async loadAll(
    rangeQuery: TimeRangeQuery,
    yearQuery?: YearQuery,
  ): Promise<{ rangeApplied: boolean; yearApplied: boolean }> {
    const [rangeApplied, yearApplied] = await Promise.all([
      this.loadRange(rangeQuery),
      this.loadYear(yearQuery ?? { endMs: rangeQuery.endMs, modelIds: rangeQuery.modelIds }),
    ]);
    return { rangeApplied, yearApplied };
  }

  /** Invalidates in-flight requests for the given channel without disposing the coordinator. */
  invalidate(channel: SyncChannel = 'all'): void {
    if (this.state.disposed) return;
    const clearRange = channel === 'all' || channel === 'range';
    const clearYear = channel === 'all' || channel === 'year';
    if (clearRange) this.rangeSync.invalidate();
    if (clearYear) this.yearSync.invalidate();
    this.update({
      ...(clearRange ? { rangeLoading: false } : {}),
      ...(clearYear ? { yearLoading: false } : {}),
    });
  }

  /** Permanently disposes the coordinator: all in-flight and future responses are silently dropped. */
  dispose(): void {
    if (this.state.disposed) return;
    this.rangeSync.invalidate();
    this.yearSync.invalidate();
    this.state = {
      ...this.state,
      rangeLoading: false,
      yearLoading: false,
      disposed: true,
    };
    this.listeners.clear();
  }
}

export function createOverviewSyncCoordinator<TRange, TYear>(
  source: OverviewDataSource<TRange, TYear>,
): OverviewSyncCoordinator<TRange, TYear> {
  return new OverviewSyncCoordinator(source);
}
