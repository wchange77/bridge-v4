import test from 'node:test';
import assert from 'node:assert/strict';
import { explainOfflineDiff } from './diff-analysis.ts';
import { classifyDiffLine } from './workbench.ts';

function analyze(text: string[], beyond = 0) {
  return explainOfflineDiff(text.map((line) => ({ text: line, kind: classifyDiffLine(line) })), text.length + beyond);
}

test('reports empty and small local diffs without guessing about unloaded lines', () => {
  assert.match(analyze([]).summary, /无可解释/);
  const small = analyze(['diff --git a/src/old.ts b/src/new.ts', '+++ b/src/new.ts', '@@ -1 +1 @@', '-old', '+new']);
  assert.equal(small.source, 'local_fallback');
  assert.equal(small.risk_level, 'low');
  assert.equal(small.review_focus, 'tests');
  assert.deepEqual(small.file_list, [{ path: 'src/new.ts', insertions: 1, deletions: 1 }]);
  const partial = analyze(['-start before the cached viewport window', '+new'], 48);
  assert.equal(partial.risk_level, 'unknown');
  assert.match(partial.summary, /2 \/ 50 行/);
  assert.equal(partial.insertions, 1);
  assert.equal(partial.deletions, 1);
});

test('flags permission boundaries, migration, configuration and wide deletions', () => {
  const boundaries = analyze(['diff --git a/src/auth.ts b/src/auth.ts', '+verify']);
  assert.equal(boundaries.risk_level, 'high');
  assert.equal(boundaries.change_kind, 'security');
  assert.equal(boundaries.review_focus, 'boundaries');
  for (const line of ['+unsafe { do_work() }', '+ALTER TABLE examples ADD a text']) {
    const code = analyze(['diff --git a/src/demo.rs b/src/demo.rs', line]);
    assert.equal(code.risk_level, 'high');
    assert.match(code.risks[0], /高风险操作/);
  }
  const migration = analyze(['diff --git a/migrations/upgrade.txt b/migrations/upgrade.txt']);
  assert.equal(migration.review_focus, 'state');
  assert.equal(migration.risk_level, 'high');
  const config = analyze(['diff --git a/.github/workflows/ci.yml b/.github/workflows/ci.yml']);
  assert.equal(config.risk_level, 'medium');
  assert.equal(config.change_kind, 'config');
  assert.equal(config.review_focus, 'deps');
  const large = analyze(['diff --git a/src/demo.ts b/src/demo.ts', ...Array(300).fill('-removed')]);
  assert.equal(large.risk_level, 'high');
  assert.equal(large.deletions, 300);
  assert.equal(large.risks.length, 2);
  const broad = analyze(Array.from({ length: 5 }, (_, n) => `diff --git a/file-${n} b/file-${n}`));
  assert.equal(broad.risk_level, 'medium');
});
