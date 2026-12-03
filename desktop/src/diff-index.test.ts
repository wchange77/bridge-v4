import assert from 'node:assert/strict';
import test from 'node:test';
import { createDiffIndex, indexDiffLine, displayDiffLine, boundedDiffRange, scanDiff } from './diff-index.ts';

test('50k lines and wide viewports keep at most 60 mounted diff rows', () => {
  for (const y of [0, 151, 2501, 49950 * 20]) {
    for (const height of [44, 190, 900, 3000]) {
      const range = boundedDiffRange(y, height, 50000);
      assert.ok(range.end - range.start <= 60);
      assert.equal(range.topPx + (range.end - range.start) * 20 + range.bottomPx, 1000000);
    }
  }
});

test('directory accounts for rename, fallback titles and hunks without keeping line text', () => {
  const index = createDiffIndex();
  const lines = ['diff --git a/old b/new','--- a/old','+++ b/new','@@ -2 +9 @@ head','+needle','diff --git unknown',
    '+++ /dev/null','@@ -7,2 +0,0 @@'];
  lines.forEach((line,i) => indexDiffLine(index, i, line));
  assert.deepEqual(index.files.map(({name,line}) => [name,line]), [['new',0],['unknown',5]]);
  assert.deepEqual(index.hunks.map(({name,line,file}) => [name,line,file]), [
    ['@@ -2 +9 @@ head',3,0],['@@ -7,2 +0,0 @@',7,1],
  ]);
  assert.equal(displayDiffLine('a'.repeat(10000)).length < 9000,true);
});

test('progressive scanning reports progress and never combines different diff versions', async () => {
  const totals : number[] = [];
  const results = await scanDiff({ total:4, hash:'a', read: async(start) => ({
    hash:'a',start,lines:[{kind:'text',text: start === 1 ? 'Needle' : 'plain'}],
  }) }, 'NEEDLE', new AbortController().signal, (done) => totals.push(done));
  assert.deepEqual(results?.matches,[1]);
  assert.deepEqual(totals,[1,2,3,4]);
  const stale = await scanDiff({ total:1, hash:'b',read:async() => ({ hash:'a',start:0,lines:[{kind:'text',text:'x'}] }) }, '', new AbortController().signal);
  assert.equal(stale,undefined);
  const aborted = new AbortController();
  aborted.abort();
  assert.equal(await scanDiff({ total:2, hash:'a',read:async () => assert.fail('aborted read') }, '', aborted.signal),undefined);
});
