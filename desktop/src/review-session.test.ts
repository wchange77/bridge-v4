import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parsePatch } from './diff-patch.ts';
import {
  evaluateReviewMode,
  MAX_INTERACTIVE_DIFF_BYTES,
  MAX_INTERACTIVE_HUNKS,
  planBatchUnstagePaths,
  planUnstagePaths,
  ReviewSessionController,
  utf8ByteLength,
  type ReviewFileDetailPayload,
  type ReviewSummaryPayload,
  type ReviewTransport,
} from './review-session.ts';

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeSummary(rev: number, paths: string[] = ['a.ts']): ReviewSummaryPayload {
  return {
    workspace: 'ws1',
    rev,
    availability: 'available',
    headDrifted: false,
    files: paths.map((path) => ({
      path,
      kind: 'update',
      added: 1,
      removed: 1,
      binary: false,
    })),
  };
}

function makeMultiHunkTexts(hunkCount: number): { baseText: string; text: string } {
  const baseLines: string[] = [];
  const nextLines: string[] = [];
  for (let i = 0; i < hunkCount; i++) {
    baseLines.push(`old-${i}`);
    nextLines.push(`new-${i}`);
    // 8 unchanged separator lines guarantees each change stays its own distinct hunk (context=3 -> needs >=7).
    for (let k = 0; k < 8; k++) {
      const ctx = `ctx-${i}-${k}`;
      baseLines.push(ctx);
      nextLines.push(ctx);
    }
  }
  return {
    baseText: `${baseLines.join('\n')}\n`,
    text: `${nextLines.join('\n')}\n`,
  };
}

test('monotonic rev discards out-of-order summary responses via applySummary and racing refreshSummary', async () => {
  const slowSummary = deferred<ReviewSummaryPayload>();
  const fastSummary = deferred<ReviewSummaryPayload>();
  let calls = 0;

  const transport: ReviewTransport = {
    getReview: () => (++calls === 1 ? slowSummary.promise : fastSummary.promise),
    getReviewFile: async () => {
      throw new Error('unused');
    },
    setReviewBase: async () => {
      throw new Error('unused');
    },
    writeFile: async () => {
      throw new Error('unused');
    },
  };

  const ctrl = new ReviewSessionController(transport);
  const pSlow = ctrl.refreshSummary();
  const pFast = ctrl.refreshSummary();

  // Newer response rev=5 settles first.
  fastSummary.resolve(makeSummary(5, ['newer.ts']));
  assert.equal(await pFast, true);
  assert.equal(ctrl.snapshot().rev, 5);
  assert.equal(ctrl.snapshot().summary?.files[0]?.path, 'newer.ts');

  // Older response rev=2 settles later -> MUST be discarded!
  slowSummary.resolve(makeSummary(2, ['stale.ts']));
  assert.equal(await pSlow, false);
  assert.equal(ctrl.snapshot().rev, 5);
  assert.equal(ctrl.snapshot().summary?.files[0]?.path, 'newer.ts');

  // Direct applySummary with lower rev is also rejected, while rev >= 5 succeeds.
  assert.equal(ctrl.applySummary(makeSummary(4, ['old.ts'])), false);
  assert.equal(ctrl.snapshot().rev, 5);
  assert.equal(ctrl.applySummary(makeSummary(6, ['latest.ts'])), true);
  assert.equal(ctrl.snapshot().rev, 6);
});

test('ignoreWhitespace (-w) blocks accept, reject, and stage with explicit reason and zero transport calls', async () => {
  let baseCalls = 0;
  let writeCalls = 0;
  let stageCalls = 0;

  const transport: ReviewTransport = {
    getReview: async () => makeSummary(1, ['app.ts']),
    getReviewFile: async () => ({
      baseExists: true,
      exists: true,
      binary: false,
      truncated: false,
      baseText: 'line1\nold\nline3\n',
      text: 'line1\nnew\nline3\n',
      baseSha256: 'base-sha-1',
      sha256: 'disk-sha-1',
    }),
    setReviewBase: async () => {
      baseCalls += 1;
      return { review: makeSummary(2, []), baseSha256: 'base-sha-2' };
    },
    writeFile: async () => {
      writeCalls += 1;
      return { sha256: 'disk-sha-2', baselineAdvanced: false };
    },
    stageHunkPatch: async () => {
      stageCalls += 1;
    },
  };

  const ctrl = new ReviewSessionController(transport, { ignoreWhitespace: true });
  await ctrl.refreshSummary();
  await ctrl.openFile('app.ts');

  const a = await ctrl.acceptHunkAt(0);
  const r = await ctrl.rejectHunkAt(0);
  const s = await ctrl.stageHunkAt(0);

  assert.equal(a.ok, false);
  assert.equal(r.ok, false);
  assert.equal(s.ok, false);
  assert.ok(a.reason?.includes('-w'));
  assert.ok(r.reason?.includes('-w'));
  assert.ok(s.reason?.includes('-w'));
  assert.equal(baseCalls, 0);
  assert.equal(writeCalls, 0);
  assert.equal(stageCalls, 0);
});

test('auto-degradation enforces exact 256 KiB UTF-8 byte boundary (including CJK) and 50 vs 51 hunks', async () => {
  // Exact ASCII 256 KiB boundary: 262_144 interactive, 262_145 degraded.
  const asciiExact = 'a'.repeat(MAX_INTERACTIVE_DIFF_BYTES);
  const asciiOver = 'a'.repeat(MAX_INTERACTIVE_DIFF_BYTES + 1);
  assert.equal(evaluateReviewMode({ baseText: '', text: asciiExact, hunkCount: 1 }).mode, 'interactive');
  const asciiDeg = evaluateReviewMode({ baseText: '', text: asciiOver, hunkCount: 1 });
  assert.equal(asciiDeg.mode, 'degraded');
  assert.ok(asciiDeg.reason?.includes('256 KiB'));

  // Multi-byte UTF-8 Chinese characters (3 bytes each):
  // 87_381 * 3 = 262_143 <= 262_144 (interactive), 87_382 * 3 = 262_146 > 262_144 (degraded)!
  const cjkUnder = '中'.repeat(87_381);
  const cjkOver = '中'.repeat(87_382);
  assert.equal(utf8ByteLength(cjkUnder), 262_143);
  assert.equal(utf8ByteLength(cjkOver), 262_146);
  assert.equal(cjkOver.length < MAX_INTERACTIVE_DIFF_BYTES, true);
  assert.equal(evaluateReviewMode({ baseText: '', text: cjkUnder, hunkCount: 1 }).mode, 'interactive');
  assert.equal(evaluateReviewMode({ baseText: '', text: cjkOver, hunkCount: 1 }).mode, 'degraded');

  // Exact 50 vs 51 hunks boundary via controller.openFile + blocked actions when degraded.
  const h50 = makeMultiHunkTexts(MAX_INTERACTIVE_HUNKS);
  const h51 = makeMultiHunkTexts(MAX_INTERACTIVE_HUNKS + 1);
  let activePayload: ReviewFileDetailPayload = {
    baseExists: true,
    exists: true,
    binary: false,
    truncated: false,
    baseText: h50.baseText,
    text: h50.text,
    baseSha256: 'b50',
    sha256: 'd50',
  };
  let mutCalls = 0;

  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(1, ['many.ts']),
    getReviewFile: async () => activePayload,
    setReviewBase: async () => {
      mutCalls += 1;
      return { review: makeSummary(2, ['many.ts']), baseSha256: 'b-next' };
    },
    writeFile: async () => {
      mutCalls += 1;
      return { sha256: 'd-next', baselineAdvanced: false };
    },
  });

  await ctrl.openFile('many.ts');
  assert.equal(ctrl.snapshot().activeDiff?.hunks.length, 50);
  assert.equal(ctrl.snapshot().mode, 'interactive');

  activePayload = {
    ...activePayload,
    baseText: h51.baseText,
    text: h51.text,
    baseSha256: 'b51',
    sha256: 'd51',
  };
  await ctrl.openFile('many.ts');
  assert.equal(ctrl.snapshot().activeDiff?.hunks.length, 51);
  assert.equal(ctrl.snapshot().mode, 'degraded');
  assert.ok(ctrl.snapshot().degradedReason?.includes('50'));

  const blocked = await ctrl.acceptHunkAt(0);
  assert.equal(blocked.ok, false);
  assert.equal(mutCalls, 0);
});

test('planUnstagePaths returns deduplicated [oldPath, newPath] for renames/copies', async () => {
  assert.deepEqual(
    planUnstagePaths({ change: 'renamed', fromPath: 'src/old.ts', path: 'src/new.ts' }),
    ['src/old.ts', 'src/new.ts'],
  );
  assert.deepEqual(
    planUnstagePaths({ change: 'copied', fromPath: 'src/tpl.ts', path: 'src/copy.ts' }),
    ['src/tpl.ts', 'src/copy.ts'],
  );
  // Identical fromPath and path deduplicates to single entry.
  assert.deepEqual(
    planUnstagePaths({ change: 'renamed', fromPath: 'src/same.ts', path: 'src/same.ts' }),
    ['src/same.ts'],
  );
  assert.deepEqual(
    planBatchUnstagePaths([
      { change: 'renamed', fromPath: 'a.ts', path: 'b.ts' },
      { change: 'modified', path: 'b.ts' },
      { change: 'copied', fromPath: 'a.ts', path: 'c.ts' },
    ]),
    ['a.ts', 'b.ts', 'c.ts'],
  );

  let unstaged: readonly string[] = [];
  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(1),
    getReviewFile: async () => {
      throw new Error('unused');
    },
    setReviewBase: async () => {
      throw new Error('unused');
    },
    writeFile: async () => {
      throw new Error('unused');
    },
    unstagePaths: async (paths) => {
      unstaged = paths;
    },
  });
  const res = await ctrl.unstageFile({ change: 'renamed', fromPath: 'docs/a.md', path: 'docs/b.md' });
  assert.equal(res.ok, true);
  assert.deepEqual(unstaged, ['docs/a.md', 'docs/b.md']);
});

test('interactive acceptHunkAt, rejectHunkAt, and stageHunkAt execute complete multi-hunk lifecycle', async () => {
  const two = makeMultiHunkTexts(2);
  let serverBase = two.baseText;
  let serverDisk = two.text;
  let serverBaseSha = 'base-1';
  let serverDiskSha = 'disk-1';
  let serverRev = 1;
  let stagedPatch = '';

  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(serverRev, ['work.ts']),
    getReviewFile: async () => ({
      baseExists: true,
      exists: true,
      binary: false,
      truncated: false,
      baseText: serverBase,
      text: serverDisk,
      baseSha256: serverBaseSha,
      sha256: serverDiskSha,
    }),
    setReviewBase: async (_path, nextBase, expectedBaseSha) => {
      assert.equal(expectedBaseSha, serverBaseSha);
      serverBase = nextBase;
      serverRev += 1;
      serverBaseSha = `base-${serverRev}`;
      const files = serverBase === serverDisk ? [] : ['work.ts'];
      return { review: makeSummary(serverRev, files), baseSha256: serverBaseSha };
    },
    writeFile: async (_path, nextText, expectedSha) => {
      assert.equal(expectedSha, serverDiskSha);
      serverDisk = nextText;
      serverDiskSha = 'disk-after-reject';
      return { sha256: serverDiskSha, baselineAdvanced: false };
    },
    stageHunkPatch: async (patch) => {
      stagedPatch = patch;
    },
  });

  await ctrl.refreshSummary();
  await ctrl.openFile('work.ts');
  assert.equal(ctrl.snapshot().mode, 'interactive');
  assert.equal(ctrl.snapshot().activeDiff?.hunks.length, 2);

  // Stage hunk 0 -> generates valid re-parseable single-hunk unified patch.
  const stg = await ctrl.stageHunkAt(0);
  assert.equal(stg.ok, true);
  const parsedStaged = parsePatch(stagedPatch);
  assert.equal(parsedStaged.length, 1);
  assert.equal(parsedStaged[0]?.hunks.length, 1);

  // Accept hunk 0 -> baseline advances to include hunk 0, leaving only hunk 1.
  const acc = await ctrl.acceptHunkAt(0);
  assert.equal(acc.ok, true);
  assert.equal(acc.remainingHunks, 1);
  assert.equal(acc.rev, 2);
  assert.ok(serverBase.includes('new-0'));
  assert.ok(serverBase.includes('old-1'));

  // Reject remaining hunk 0 (originally hunk 1) -> disk reverts hunk 1 back to old-1, leaving 0 hunks!
  const rej = await ctrl.rejectHunkAt(0);
  assert.equal(rej.ok, true);
  assert.equal(rej.remainingHunks, 0);
  assert.equal(serverDisk, serverBase);
  assert.ok(serverDisk.includes('new-0'));
  assert.ok(serverDisk.includes('old-1'));
});

test('pure insertion, pure deletion, CRLF preservation, and dispose safety work end-to-end', async () => {
  // Pure insertion at top + pure deletion at bottom with CRLF line endings.
  let serverBase = 'a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng\r\nh\r\ni\r\nj\r\n';
  let serverDisk = 'HEAD\r\na\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng\r\nh\r\ni\r\n';
  let rev = 1;
  const inflightOpen = deferred<ReviewFileDetailPayload>();
  let openCalls = 0;

  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(rev, ['crlf.ts']),
    getReviewFile: () => {
      openCalls += 1;
      if (openCalls === 1) {
        return Promise.resolve({
          baseExists: true,
          exists: true,
          binary: false,
          truncated: false,
          baseText: serverBase,
          text: serverDisk,
          baseSha256: `b${rev}`,
          sha256: `d${rev}`,
        });
      }
      return inflightOpen.promise;
    },
    setReviewBase: async (_p, nextBase) => {
      serverBase = nextBase;
      rev += 1;
      return { review: makeSummary(rev, ['crlf.ts']), baseSha256: `b${rev}` };
    },
    writeFile: async (_p, nextText) => {
      serverDisk = nextText;
      return { sha256: `d-updated`, baselineAdvanced: false };
    },
  });

  await ctrl.openFile('crlf.ts');
  assert.equal(ctrl.snapshot().activeDiff?.hunks.length, 2);

  // Accept pure top insertion -> CRLF preserved, 'HEAD\r\n' added to base.
  const accTop = await ctrl.acceptHunkAt(0);
  assert.equal(accTop.ok, true);
  assert.equal(accTop.remainingHunks, 1);
  assert.ok(serverBase.startsWith('HEAD\r\na\r\n'));

  // Reject pure bottom deletion -> 'j\r\n' restored to disk with CRLF preserved.
  const rejBot = await ctrl.rejectHunkAt(0);
  assert.equal(rejBot.ok, true);
  assert.equal(rejBot.remainingHunks, 0);
  assert.equal(serverDisk, serverBase);

  // Dispose discards in-flight openFile cleanly.
  const pendingOpen = ctrl.openFile('other.ts');
  ctrl.dispose();
  inflightOpen.resolve({
    baseExists: true,
    exists: true,
    binary: false,
    truncated: false,
    baseText: 'x\n',
    text: 'y\n',
    baseSha256: 'bx',
    sha256: 'dx',
  });
  assert.equal(await pendingOpen, false);
  assert.equal(ctrl.snapshot().activePath, null);
});

test('file switch immediately disables writes, preserves in-flight target, enforces write lock, and surfaces IPC errors', async () => {
  const openB = deferred<ReviewFileDetailPayload>();
  const writeBase = deferred<{ review: ReviewSummaryPayload; baseSha256: string }>();
  let writeFileCalls = 0;
  let setBaseCalls = 0;

  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(1, ['a.ts', 'b.ts']),
    getReviewFile: (path) => {
      if (path === 'a.ts') {
        return Promise.resolve({
          baseExists: true,
          exists: true,
          binary: false,
          truncated: false,
          baseText: 'old-a\n',
          text: 'new-a\n',
          baseSha256: 'ba1',
          sha256: 'da1',
        });
      }
      return openB.promise;
    },
    setReviewBase: () => {
      setBaseCalls += 1;
      return writeBase.promise;
    },
    writeFile: async () => {
      writeFileCalls += 1;
      return { sha256: 'd-next', baselineAdvanced: false };
    },
  });

  await ctrl.refreshSummary();
  assert.equal(await ctrl.openFile('a.ts'), true);
  assert.equal(ctrl.snapshot().activePath, 'a.ts');

  // Switch A -> B: before B returns, writes MUST be disabled immediately so A cannot be mutated
  // and B's in-flight fileSeq is never invalidated.
  const switchPromise = ctrl.openFile('b.ts');
  assert.equal(ctrl.snapshot().loadingFile, true);
  assert.equal(ctrl.snapshot().pendingPath, 'b.ts');
  assert.equal(ctrl.snapshot().activePath, null);
  assert.equal(ctrl.checkHunkAction('reject').allowed, false);

  const blockedReject = await ctrl.rejectHunkAt(0);
  const blockedAccept = await ctrl.acceptHunkAt(0);
  assert.equal(blockedReject.ok, false);
  assert.equal(blockedAccept.ok, false);
  assert.equal(writeFileCalls, 0);
  assert.equal(setBaseCalls, 0);

  // Resolve B -> succeeds cleanly without being dropped.
  openB.resolve({
    baseExists: true,
    exists: true,
    binary: false,
    truncated: false,
    baseText: 'old-b\n',
    text: 'new-b\n',
    baseSha256: 'bb1',
    sha256: 'db1',
  });
  assert.equal(await switchPromise, true);
  assert.equal(ctrl.snapshot().loadingFile, false);
  assert.equal(ctrl.snapshot().activePath, 'b.ts');

  // Re-entrancy lock during write + IPC error surfacing.
  const inflightAccept = ctrl.acceptHunkAt(0);
  assert.equal(ctrl.snapshot().busyAction, 'accept');
  const dupAccept = await ctrl.acceptHunkAt(0);
  const dupReject = await ctrl.rejectHunkAt(0);
  assert.equal(dupAccept.ok, false);
  assert.equal(dupReject.ok, false);
  assert.equal(setBaseCalls, 1);
  assert.equal(writeFileCalls, 0);

  writeBase.reject(new Error('CAS expected_base_sha mismatch'));
  const failed = await inflightAccept;
  assert.equal(failed.ok, false);
  assert.equal(failed.reason, 'CAS expected_base_sha mismatch');
  assert.equal(ctrl.snapshot().busyAction, null);
  assert.equal(ctrl.snapshot().lastError, 'CAS expected_base_sha mismatch');
});

test('stepHunk/selectHunk operates on selected non-zero hunk and preserves exact trailing newline semantics', async () => {
  const two = makeMultiHunkTexts(2);
  let serverBase = two.baseText;
  let serverDisk = two.text;
  let rev = 1;

  const ctrl = new ReviewSessionController({
    getReview: async () => makeSummary(rev, ['multi.ts', 'eof.ts']),
    getReviewFile: async (path) => {
      if (path === 'eof.ts') {
        return {
          baseExists: true,
          exists: true,
          binary: false,
          truncated: false,
          baseText: 'a\n',
          text: 'a',
          baseSha256: 'be1',
          sha256: 'de1',
        };
      }
      return {
        baseExists: true,
        exists: true,
        binary: false,
        truncated: false,
        baseText: serverBase,
        text: serverDisk,
        baseSha256: `b${rev}`,
        sha256: `d${rev}`,
      };
    },
    setReviewBase: async (_p, nextBase) => {
      serverBase = nextBase;
      rev += 1;
      return { review: makeSummary(rev, ['multi.ts']), baseSha256: `b${rev}` };
    },
    writeFile: async (_p, nextText) => {
      serverDisk = nextText;
      return { sha256: 'd-next', baselineAdvanced: false };
    },
  });

  await ctrl.openFile('multi.ts');
  assert.equal(ctrl.snapshot().selectedHunkIndex, 0);
  assert.equal(ctrl.stepHunk(1), 1);
  assert.equal(ctrl.snapshot().selectedHunkIndex, 1);

  // Default acceptHunkAt() accepts selected hunk #1, leaving hunk #0 intact!
  const accSecond = await ctrl.acceptHunkAt();
  assert.equal(accSecond.ok, true);
  assert.equal(accSecond.remainingHunks, 1);
  assert.equal(ctrl.snapshot().selectedHunkIndex, 0);
  assert.ok(serverBase.includes('old-0'));
  assert.ok(serverBase.includes('new-1'));

  // Exact trailing-newline difference: base='a\n' vs disk='a'.
  await ctrl.openFile('eof.ts');
  assert.equal(ctrl.snapshot().activeDiff?.hunks.length, 1);
  const accEof = await ctrl.acceptHunkAt();
  assert.equal(accEof.ok, true);
  assert.equal(accEof.remainingHunks, 0);
  assert.equal(serverBase, 'a');

  await ctrl.openFile('eof.ts');
  const rejEof = await ctrl.rejectHunkAt();
  assert.equal(rejEof.ok, true);
  assert.equal(rejEof.remainingHunks, 0);
  assert.equal(serverDisk, 'a\n');
});
