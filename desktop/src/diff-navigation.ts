import { createDiffIndex, scanDiff, type DiffHeading, type DiffSource } from './diff-index.ts';
import type { DiffFile, ReviewFileInput } from './diff-patch.ts';
import {
  planUnstagePaths,
  ReviewSessionController,
  type HunkActionResult,
  type ReviewTransport,
  type UnstagePathTarget,
} from './review-session.ts';
import { formatReviewSessionStatus } from './ui-wiring.ts';

export { planUnstagePaths, ReviewSessionController };

export interface AttachReviewBaseOptions {
  readonly transport: ReviewTransport;
  readonly ignoreWhitespace?: boolean;
  readonly onStatus?: (text: string) => void;
  readonly onMutated?: () => void;
}

export interface AttachedReviewSession {
  readonly controller: ReviewSessionController;
  refresh(): Promise<boolean>;
  openFile(path: string): Promise<boolean>;
  selectHunk(index: number): number;
  stepHunk(delta: number): number;
  acceptHunk(index?: number): Promise<HunkActionResult>;
  rejectHunk(index?: number): Promise<HunkActionResult>;
  planUnstage(target: UnstagePathTarget): string[];
  dispose(): void;
}

/** Formats a human display label for a baseline review file while keeping raw `file.path` as option value. */
export function formatReviewFileLabel(file: ReviewFileInput): string {
  const stats = file.binary ? '二进制' : `+${file.added}/-${file.removed}`;
  return `${file.path} (${stats})`;
}

/**
 * Matches a Git diff heading display name against raw baseline summary paths.
 * Returns the exact raw path only on an unambiguous match; escaped/quoted/truncated labels are never sent raw to IPC.
 */
export function resolveSummaryRawPath(
  files: readonly ReviewFileInput[] | undefined,
  displayName: string,
): string | null {
  if (!files?.length || !displayName) return null;
  const exact = files.find((item) => item.path === displayName);
  return exact ? exact.path : null;
}

/** Renders the active baseline diff hunk as plain text from the same `DiffFile` source used by hunk mutations. */
export function formatBaselineHunkPreview(diff: DiffFile, selectedHunkIndex: number): string {
  if (!diff.hunks.length) {
    return `${diff.path}（当前文件无待审差异块）`;
  }
  const idx = Math.max(0, Math.min(diff.hunks.length - 1, Math.floor(selectedHunkIndex)));
  const hunk = diff.hunks[idx]!;
  const lines: string[] = [
    `[基线审阅块 ${idx + 1} / ${diff.hunks.length}] ${diff.path}`,
    hunk.header,
  ];
  for (const line of hunk.lines) {
    const prefix = line.kind === 'add' ? '+' : line.kind === 'del' ? '-' : ' ';
    lines.push(`${prefix}${line.text}`);
  }
  return lines.join('\n');
}

/**
 * Mounts a `ReviewSessionController` onto a `#diff-nav` panel (strictly via safe DOM properties):
 * uses raw `ReviewFile.path` as identifier, renders/navigates/mutates from the same baseline diff hunks,
 * enforces monotonic `rev`, `-w` guard, 256 KiB / 50-hunk degradation, and synchronizes after writes.
 */
export function attachReviewBase(
  panel: ParentNode,
  options: AttachReviewBaseOptions,
): AttachedReviewSession {
  const controller = new ReviewSessionController(options.transport, {
    ignoreWhitespace: options.ignoreWhitespace,
  });

  const bar = panel.querySelector<HTMLElement>('#diff-review-bar');
  const reviewFiles = panel.querySelector<HTMLSelectElement>('#diff-review-files');
  const ignoreWs = panel.querySelector<HTMLInputElement>('#diff-review-ignore-ws');
  const prevHunkBtn = panel.querySelector<HTMLButtonElement>('#diff-review-prev-hunk');
  const nextHunkBtn = panel.querySelector<HTMLButtonElement>('#diff-review-next-hunk');
  const acceptBtn = panel.querySelector<HTMLButtonElement>('#diff-review-accept-hunk');
  const rejectBtn = panel.querySelector<HTMLButtonElement>('#diff-review-reject-hunk');
  const reviewStatus = panel.querySelector<HTMLElement>('#diff-review-status');
  const reviewPreview = panel.querySelector<HTMLElement>('#diff-review-preview');

  if (bar) bar.hidden = false;
  if (ignoreWs) ignoreWs.checked = Boolean(options.ignoreWhitespace);

  let renderedFileSig = '';

  const syncFileSelect = (files: readonly ReviewFileInput[], selectedRawPath: string | null) => {
    if (!reviewFiles) return;
    const sig = files.map((f) => `${f.path}\0${f.added}\0${f.removed}\0${f.binary}`).join('\n');
    if (sig !== renderedFileSig) {
      renderedFileSig = sig;
      while (reviewFiles.options.length > 1) reviewFiles.remove(1);
      for (const file of files) {
        const opt = document.createElement('option');
        opt.value = file.path;
        opt.textContent = formatReviewFileLabel(file);
        reviewFiles.append(opt);
      }
    }
    const desired = selectedRawPath && files.some((f) => f.path === selectedRawPath) ? selectedRawPath : '';
    if (reviewFiles.value !== desired) reviewFiles.value = desired;
  };

  const paintReview = (extraNotice = '') => {
    const snap = controller.snapshot();
    const view = formatReviewSessionStatus(snap);
    const text = extraNotice ? `${view.text} · ${extraNotice}` : view.text;
    syncFileSelect(snap.summary?.files ?? [], snap.pendingPath ?? snap.activePath);
    if (reviewStatus) {
      reviewStatus.textContent = text;
      reviewStatus.dataset.degraded = String(view.degraded);
    }
    if (prevHunkBtn) prevHunkBtn.disabled = view.navDisabled;
    if (nextHunkBtn) nextHunkBtn.disabled = view.navDisabled;
    if (acceptBtn) {
      acceptBtn.disabled = view.hunkActionsDisabled;
      acceptBtn.title = view.disabledReason ?? '';
    }
    if (rejectBtn) {
      rejectBtn.disabled = view.hunkActionsDisabled;
      rejectBtn.title = view.disabledReason ?? '';
    }
    if (reviewPreview) {
      if (snap.activeDiff && snap.activePath) {
        reviewPreview.hidden = false;
        reviewPreview.textContent = formatBaselineHunkPreview(snap.activeDiff, view.selectedHunkIndex);
      } else {
        reviewPreview.hidden = true;
        reviewPreview.textContent = '';
      }
    }
    options.onStatus?.(text);
  };

  const unsubscribe = controller.subscribe(() => paintReview());
  paintReview();

  const onSelectFile = () => {
    const rawPath = reviewFiles?.value ?? '';
    if (rawPath) void controller.openFile(rawPath);
  };
  const onToggleWs = () => {
    controller.setIgnoreWhitespace(Boolean(ignoreWs?.checked));
  };
  const onPrevHunk = () => {
    controller.stepHunk(-1);
  };
  const onNextHunk = () => {
    controller.stepHunk(1);
  };
  const onAccept = async () => {
    const res = await controller.acceptHunkAt();
    if (res.ok) {
      await controller.refreshSummary();
      options.onMutated?.();
    } else if (res.reason) {
      paintReview(res.reason);
    }
  };
  const onReject = async () => {
    const res = await controller.rejectHunkAt();
    if (res.ok) {
      await controller.refreshSummary();
      options.onMutated?.();
    } else if (res.reason) {
      paintReview(res.reason);
    }
  };

  reviewFiles?.addEventListener('change', onSelectFile);
  ignoreWs?.addEventListener('change', onToggleWs);
  prevHunkBtn?.addEventListener('click', onPrevHunk);
  nextHunkBtn?.addEventListener('click', onNextHunk);
  acceptBtn?.addEventListener('click', onAccept);
  rejectBtn?.addEventListener('click', onReject);

  return {
    controller,
    refresh: () => controller.refreshSummary(),
    openFile: (path: string) => controller.openFile(path),
    selectHunk: (index: number) => controller.selectHunk(index),
    stepHunk: (delta: number) => controller.stepHunk(delta),
    acceptHunk: async (index?: number) => {
      const res = await controller.acceptHunkAt(index);
      if (res.ok) {
        await controller.refreshSummary();
        options.onMutated?.();
      }
      return res;
    },
    rejectHunk: async (index?: number) => {
      const res = await controller.rejectHunkAt(index);
      if (res.ok) {
        await controller.refreshSummary();
        options.onMutated?.();
      }
      return res;
    },
    planUnstage: (target: UnstagePathTarget) => planUnstagePaths(target),
    dispose() {
      reviewFiles?.removeEventListener('change', onSelectFile);
      ignoreWs?.removeEventListener('change', onToggleWs);
      prevHunkBtn?.removeEventListener('click', onPrevHunk);
      nextHunkBtn?.removeEventListener('click', onNextHunk);
      acceptBtn?.removeEventListener('click', onAccept);
      rejectBtn?.removeEventListener('click', onReject);
      unsubscribe();
      controller.dispose();
      if (reviewFiles) {
        while (reviewFiles.options.length > 1) reviewFiles.remove(1);
        reviewFiles.value = '';
      }
      if (reviewPreview) {
        reviewPreview.hidden = true;
        reviewPreview.textContent = '';
      }
      if (bar) bar.hidden = true;
    },
  };
}

export function setupDiffNavigation(jump: (line: number) => void) {
  const panel = document.querySelector<HTMLDetailsElement>('#diff-nav')!;
  const files = panel.querySelector<HTMLSelectElement>('#diff-files')!;
  const find = panel.querySelector<HTMLInputElement>('#diff-search')!;
  const status = panel.querySelector<HTMLElement>('#diff-nav-status')!;
  const previous = panel.querySelector<HTMLButtonElement>('#diff-previous')!;
  const next = panel.querySelector<HTMLButtonElement>('#diff-next')!;
  let source: DiffSource | undefined;
  let controller: AbortController | undefined;
  let reviewSession: AttachedReviewSession | undefined;
  let index = createDiffIndex();
  let cursor = -1;
  let complete = false;
  let query = '';

  function paint(count: number) {
    if (files.options.length > index.files.length + 1) files.length = 1;
    index.files.forEach((file, position) => {
      const existing = files.options[position + 1];
      if (!existing) files.add(new Option(file.name, String(file.line)));
      else if (existing.text !== file.name) existing.text = file.name;
    });
    const countSteps = query ? index.matches.length : index.hunks.length;
    previous.disabled = next.disabled = !countSteps;
    const position = cursor < 0 ? '' : (cursor + 1) + ' / ';
    status.textContent = source
      ? (query ? position + countSteps + ' 处匹配' : index.files.length + ' 文件 · ' + position + countSteps + ' 个 hunk') +
        (complete ? '' : ' · 已读 ' + count + ' / ' + source.total + ' 行')
      : '等待 Git 差异';
  }

  async function run(signal?: AbortSignal) {
    if (!source) return;
    controller?.abort();
    const request = new AbortController();
    const cancel = () => { if (!panel.open) request.abort(); };
    signal?.addEventListener('abort', cancel, { once:true });
    controller = request;
    const current = source;
    complete = false;
    index = createDiffIndex();
    cursor = -1;
    query = find.value.trim();
    paint(0);
    try {
      const result = await scanDiff(current, query, request.signal, (count, partial) => { index = partial; paint(count); });
      if (request.signal.aborted) return;
      if (!result) { status.textContent = '差异已变化，请重新查询。'; return; }
      complete = true;
      index = result;
      paint(current.total);
    } catch {
      if (!request.signal.aborted) status.textContent = '未能读取差异目录，请重试。';
    } finally {
      signal?.removeEventListener('abort', cancel);
    }
  }

  function step(direction: number) {
    const rows = query ? index.matches : index.hunks.map((hunk) => hunk.line);
    if (!rows.length) return;
    cursor = cursor < 0 ? (direction > 0 ? 0 : rows.length - 1) : (cursor + direction + rows.length) % rows.length;
    jump(rows[cursor]);
    const current = status.textContent ?? '';
    status.textContent = current.replace(/^(?:\d+ \/ )?(\d+ 处匹配|\d+ 文件 · (?:\d+ \/ )?\d+ 个 hunk)/,
      query ? (cursor + 1) + ' / ' + rows.length + ' 处匹配' :
        index.files.length + ' 文件 · ' + (cursor + 1) + ' / ' + rows.length + ' 个 hunk');
  }

  panel.addEventListener('toggle', () => {
    if (panel.open) { if (!complete) void run(); }
    else controller?.abort();
  });
  panel.querySelector<HTMLFormElement>('form')!.onsubmit = (event) => { event.preventDefault(); void run(); };
  files.onchange = () => {
    if (files.value) jump(Number(files.value));
    const selectedLabel = files.options[files.selectedIndex]?.text;
    if (reviewSession && files.value && selectedLabel) {
      const rawPath = resolveSummaryRawPath(reviewSession.controller.snapshot().summary?.files, selectedLabel);
      if (rawPath) void reviewSession.openFile(rawPath);
    }
  };
  previous.onclick = () => step(-1);
  next.onclick = () => step(1);
  return {
    setSource(nextSource?: DiffSource) {
      if ((!source && !nextSource) || (source && nextSource && source.key === nextSource.key && source.hash === nextSource.hash)) return;
      controller?.abort();
      source = nextSource;
      complete = false;
      index = createDiffIndex();
      cursor = -1;
      paint(0);
      if (panel.open && source) void run();
    },
    files: (): readonly DiffHeading[] => index.files,
    async prepare(signal: AbortSignal) { if (!complete && !panel.open) await run(signal); },
    goto(name: string) {
      const file = index.files.find((heading) => heading.name === name);
      if (file) jump(file.line);
      if (reviewSession && name) {
        const rawPath = resolveSummaryRawPath(reviewSession.controller.snapshot().summary?.files, name);
        if (rawPath) void reviewSession.openFile(rawPath);
      }
    },
    open() { panel.open = true; find.focus(); },
    attachReviewBase(options: AttachReviewBaseOptions): AttachedReviewSession {
      reviewSession?.dispose();
      reviewSession = attachReviewBase(panel, options);
      return reviewSession;
    },
    detachReviewBase() {
      reviewSession?.dispose();
      reviewSession = undefined;
    },
    refreshReviewBase() {
      if (reviewSession) void reviewSession.refresh();
    },
  };
}
