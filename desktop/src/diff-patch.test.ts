import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  diffAnnotationId,
  diffAnnotationLine,
  diffLineWords,
  escapeHtml,
  hunkPatch,
  hunkWordDiffs,
  overlayRanges,
  parsePatch,
  patchOf,
  patchSections,
  renderDiffSpans,
  reviewDiffFile,
  sessionPatch,
  splitRows,
  unquote,
  unstagePathsFor,
  type CharRange,
  type DiffLine,
  type PatchChangeInput,
  type ReviewFileContent,
  type ReviewFileInput,
} from './diff-patch.ts';

const slice = (text: string, ranges: readonly CharRange[]) => ranges.map((r) => text.slice(r.start, r.end));

const modified = `diff --git a/src/main.go b/src/main.go
index 3b18e51..a2f9c3d
--- a/src/main.go
+++ b/src/main.go
@@ -1,4 +1,5 @@ package main
 package main

-import "fmt"
+import (
+\t"fmt"
+)

@@ -10,3 +11,2 @@ func main() {
 \ta()
--- x
 \tb()
`;

test('1. parsePatch reads modified hunks with line numbers and counts off header so "-- x" stays a deleted line', () => {
  const files = parsePatch(modified);
  assert.equal(files.length, 1);
  const f = files[0]!;
  assert.equal(f.path, 'src/main.go');
  assert.equal(f.change, 'modified');
  assert.equal(f.binary, false);
  assert.equal(f.adds, 3);
  assert.equal(f.dels, 2);
  assert.deepEqual(f.hunks.map((h) => h.header), ['@@ -1,4 +1,5 @@ package main', '@@ -10,3 +11,2 @@ func main() {']);
  assert.deepEqual(f.hunks[0]!.lines.slice(1, 4), [
    { kind: 'ctx', old: 2, new: 2, text: '' },
    { kind: 'del', old: 3, text: 'import "fmt"' },
    { kind: 'add', new: 3, text: 'import (' },
  ]);
  assert.deepEqual(f.hunks[1]!.lines, [
    { kind: 'ctx', old: 10, new: 11, text: '\ta()' },
    { kind: 'del', old: 11, text: '-- x' },
    { kind: 'ctx', old: 12, new: 12, text: '\tb()' },
  ]);
});

test('2. parsePatch reads added, deleted, renamed, binary, and octal-quoted Chinese paths', () => {
  const bs = String.fromCharCode(92);
  const octZhong = `${bs}344${bs}270${bs}255`;
  const octWen = `${bs}346${bs}226${bs}207`;
  const quotedName = `${octZhong}${bs}"q.txt`;
  const patch = `diff --git a/new file.txt b/new file.txt
new file mode 100644
index 0000000..e69de29
--- /dev/null
+++ b/new file.txt\t
@@ -0,0 +1 @@
+hello
${bs} No newline at end of file
diff --git a/old.txt b/old.txt
deleted file mode 100644
--- a/old.txt
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
diff --git a/docs/a.md b/notes/b.md
similarity index 90%
rename from docs/a.md
rename to notes/b.md
--- a/docs/a.md
+++ b/notes/b.md
@@ -1 +1 @@
-x
+y
diff --git a/shot.png b/shot.png
new file mode 100644
Binary files /dev/null and b/shot.png differ
diff --git "a/${quotedName}" "b/${quotedName}"
new file mode 100644
--- /dev/null
+++ "b/${quotedName}"
@@ -0,0 +1 @@
+z
`;
  const files = parsePatch(patch);
  assert.deepEqual(
    files.map(({ path, fromPath, change, binary, adds, dels }) => ({ path, fromPath, change, binary, adds, dels })),
    [
      { path: 'new file.txt', fromPath: undefined, change: 'added', binary: false, adds: 1, dels: 0 },
      { path: 'old.txt', fromPath: undefined, change: 'deleted', binary: false, adds: 0, dels: 2 },
      { path: 'notes/b.md', fromPath: 'docs/a.md', change: 'renamed', binary: false, adds: 1, dels: 1 },
      { path: 'shot.png', fromPath: undefined, change: 'added', binary: true, adds: 0, dels: 0 },
      { path: '中"q.txt', fromPath: undefined, change: 'added', binary: false, adds: 1, dels: 0 },
    ],
  );
  assert.deepEqual(files[0]!.hunks[0]!.lines, [{ kind: 'add', new: 1, text: 'hello', noNewline: true }]);
  assert.equal(unquote(`"${octZhong}${octWen}.ts"`), '中文.ts');
  assert.deepEqual(unstagePathsFor(files[2]!), ['docs/a.md', 'notes/b.md']);
  assert.deepEqual(unstagePathsFor(files[0]!), ['new file.txt']);
});

test('3. parsePatch handles consecutive bare sections and combined merge diffs', () => {
  const bare = '--- a/notes.md\n+++ b/notes.md\n@@ -1,1 +1,1 @@\n-old\n+new\n--- a/notes.md\n+++ b/notes.md\n@@ -3,1 +3,2 @@\n keep\n+more\n';
  assert.deepEqual(parsePatch(bare).map((f) => [f.path, f.adds, f.dels]), [
    ['notes.md', 1, 1],
    ['notes.md', 1, 0],
  ]);

  const [merge] = parsePatch('diff --cc a.txt\nindex 1,2..3\n--- a/a.txt\n+++ b/a.txt\n@@@ -1,2 -1,2 +1,3 @@@\n  same\n +ours\n+ theirs\n- gone\n');
  assert.equal(merge!.path, 'a.txt');
  assert.equal(merge!.adds, 2);
  assert.equal(merge!.dels, 1);
  assert.deepEqual(merge!.hunks[0]!.lines.map((l) => l.kind), ['ctx', 'add', 'add', 'del']);
});

test('4. parsePatch ignores malformed hunk headers and keeps parsing following files', () => {
  const files = parsePatch(`diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ garbage @@
+not counted
@@ -1 +1,x @@
diff --git a/b.txt b/b.txt
--- a/b.txt
+++ b/b.txt
@@ -1 +1 @@
-b
+B
`);
  assert.deepEqual(files.map((f) => [f.path, f.hunks.length, f.adds, f.dels]), [
    ['a.txt', 0, 0, 0],
    ['b.txt', 1, 1, 1],
  ]);
});

test('5. patchSections splits merge diffs with diff --cc and diff --combined without losing empty-hunk files', () => {
  const merge = `diff --cc web/components.json
index 0000000,6d93c11..6d93c11
--- a/web/components.json
+++ b/web/components.json
diff --combined web/vite.config.ts
index 1111111,2222222..3333333
--- a/web/vite.config.ts
+++ b/web/vite.config.ts
@@@ -1,1 -1,1 +1,1 @@@
- a
 -b
++c
`;
  const sections = patchSections(merge);
  assert.equal(sections.join(''), merge);
  assert.deepEqual(sections.map((s) => parsePatch(s)[0]!.path), ['web/components.json', 'web/vite.config.ts']);
});

test('6. splitRows pairs deletions with following additions and starts a new pair when deletions follow additions', () => {
  const [f] = parsePatch(modified);
  const text = (l: DiffLine | undefined) => l?.text;
  assert.deepEqual(splitRows(f!.hunks[0]!).map((r) => [text(r.left), text(r.right)]), [
    ['package main', 'package main'],
    ['', ''],
    ['import "fmt"', 'import ('],
    [undefined, '\t"fmt"'],
    [undefined, ')'],
    ['', ''],
  ]);

  const [f2] = parsePatch('--- a/x\n+++ b/x\n@@ -1,2 +1,1 @@\n+a\n-b\n-c\n');
  assert.deepEqual(splitRows(f2!.hunks[0]!).map((r) => [r.left?.text, r.right?.text]), [
    [undefined, 'a'],
    ['b', undefined],
    ['c', undefined],
  ]);
});

test('7. hunkPatch preserves new file mode and "\\ No newline at end of file" markers', () => {
  const added = `diff --git a/new.txt b/new.txt
new file mode 100644
index 0000000..814f4a4
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+one
+two
`;
  const [fAdded] = parsePatch(added);
  assert.equal(hunkPatch(fAdded!, fAdded!.hunks[0]!), added);

  const noEol = `diff --git a/a.txt b/a.txt
index 1e2a6a5..3b1b3f4 100644
--- a/a.txt
+++ b/a.txt
@@ -1,2 +1,2 @@
 a
-b
\\ No newline at end of file
+B
\\ No newline at end of file
`;
  const [fNoEol] = parsePatch(noEol);
  assert.equal(hunkPatch(fNoEol!, fNoEol!.hunks[0]!), noEol);
});

test('8. hunkPatch extracts one valid re-parseable hunk from a multi-hunk file', () => {
  const [f] = parsePatch(modified);
  const patch = hunkPatch(f!, f!.hunks[1]!);
  assert.ok(patch.includes('diff --git a/src/main.go b/src/main.go'));
  const reparsed = parsePatch(patch);
  assert.equal(reparsed.length, 1);
  assert.equal(reparsed[0]!.hunks.length, 1);
  assert.equal(reparsed[0]!.dels, 1);
});

test('9. patchOf distinguishes diffs, bare hunks, and raw content holding header-like lines', () => {
  const ch = (unifiedDiff: string): PatchChangeInput => ({ path: 'notes.md', kind: 'add', unifiedDiff });
  assert.match(patchOf(ch('--- a/notes.md\n+++ b/notes.md\n@@ -1 +1 @@\n-a\n+b\n')), /^--- a\/notes\.md/);
  assert.equal(patchOf(ch('@@ -1 +1 @@\n-a\n+b\n')), '--- a/notes.md\n+++ b/notes.md\n@@ -1 +1 @@\n-a\n+b\n');
  const [f] = parsePatch(patchOf(ch('# Title\n--- note\n@@ not a hunk @@\ndiff --git x\n')));
  assert.deepEqual(f!.hunks[0]!.lines.map((l) => l.text), ['# Title', '--- note', '@@ not a hunk @@', 'diff --git x']);
});

test('10. sessionPatch merges completed edits by path and omits failed or canceled edits', () => {
  const patch = sessionPatch([
    { status: 'failed', changes: [{ path: 'x.ts', kind: 'update', unifiedDiff: '@@ -1 +1 @@\n-a\n+b' }] },
    { status: 'canceled', changes: [{ path: 'y.ts', kind: 'update', unifiedDiff: '@@ -1 +1 @@\n-a\n+b' }] },
    {
      status: 'completed',
      changes: [
        { path: 'a.go', kind: 'add', unifiedDiff: 'one\ntwo\n' },
        { path: 'a.go', kind: 'update', unifiedDiff: '--- a/a.go\n+++ b/a.go\n@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n\\ No newline at end of file\n' },
      ],
    },
  ]);
  assert.ok(patch.includes('+TWO\n\\ No newline at end of file\n'));
  const files = parsePatch(patch);
  assert.deepEqual(files.map((f) => [f.path, f.change, f.hunks.length]), [['a.go', 'added', 2]]);
});

test('11. diffAnnotationId and diffAnnotationLine preserve paths containing colons', () => {
  assert.deepEqual(diffAnnotationLine(diffAnnotationId('web/src/a.ts', 12)), { path: 'web/src/a.ts', line: 12 });
  const winLike = ['C', ':', '/x:y.md'].join('');
  assert.deepEqual(diffAnnotationLine(diffAnnotationId(winLike, 3)), { path: winLike, line: 3 });
  assert.equal(diffAnnotationLine('item-42'), undefined);
});

test('12. reviewDiffFile produces context-grouped hunks with line numbers', () => {
  const file = (path: string, extra: Partial<ReviewFileInput> = {}): ReviewFileInput =>
    ({ path, kind: 'update', added: 0, removed: 0, binary: false, ...extra });
  const content = (extra: Partial<ReviewFileContent>): ReviewFileContent =>
    ({ baseText: '', baseExists: true, text: '', exists: true, binary: false, truncated: false, ...extra });

  const base = Array.from({ length: 12 }, (_, i) => `L${i + 1}`).join('\n') + '\n';
  const cur = ['L1', 'L2-mod', 'L3', 'L4', 'L5', 'L6', 'L7', 'L8', 'L9', 'L10', 'L11', 'L12-mod', 'L13-add'].join('\n') + '\n';
  const diff = reviewDiffFile(file('src/a.ts'), content({ baseText: base, text: cur }));
  assert.equal(diff.change, 'modified');
  assert.equal(diff.adds, 3);
  assert.equal(diff.dels, 2);
  assert.deepEqual(diff.hunks.map((h) => h.header), ['@@ -1,5 +1,5 @@', '@@ -9,4 +9,5 @@']);
});

test('13. reviewDiffFile handles added, deleted, binary, truncated, and trailing-newline changes', () => {
  const baseFile = (path: string, extra: Partial<ReviewFileInput> = {}): ReviewFileInput =>
    ({ path, kind: 'update', added: 0, removed: 0, binary: false, ...extra });
  const baseContent = (extra: Partial<ReviewFileContent>): ReviewFileContent =>
    ({ baseText: '', baseExists: true, text: '', exists: true, binary: false, truncated: false, ...extra });

  const added = reviewDiffFile(baseFile('new.ts', { kind: 'add' }), baseContent({ baseExists: false, text: 'one\ntwo\n' }));
  assert.equal(added.change, 'added');
  assert.equal(added.hunks[0]!.header, '@@ -0,0 +1,2 @@');

  const deleted = reviewDiffFile(baseFile('old.ts', { kind: 'delete' }), baseContent({ exists: false, baseText: 'gone' }));
  assert.deepEqual(deleted.hunks[0]!.lines, [{ kind: 'del', old: 1, text: 'gone', noNewline: true }]);

  const bin = reviewDiffFile(baseFile('pic.png', { kind: 'add', binary: true }), baseContent({ baseExists: false, binary: true }));
  assert.equal(bin.binary, true);
  assert.equal(bin.hunks.length, 0);

  const trunc = reviewDiffFile(baseFile('big.log', { added: 500, removed: 10 }), baseContent({ truncated: true }));
  assert.equal(trunc.truncated, true);
  assert.equal(trunc.adds, 500);
  assert.equal(trunc.dels, 10);

  const eol = reviewDiffFile(baseFile('eol.txt'), baseContent({ baseText: 'a\nb\n', text: 'a\nb' }));
  assert.deepEqual(eol.hunks[0]!.lines, [
    { kind: 'ctx', old: 1, new: 1, text: 'a' },
    { kind: 'del', old: 2, text: 'b' },
    { kind: 'add', new: 2, text: 'b', noNewline: true },
  ]);
});

test('14. reviewDiffFile degrades cleanly past MYERS_MAX_D=1000 into a single replace block', () => {
  const oldText = Array.from({ length: 600 }, (_, i) => `old_${i}`).join('\n') + '\n';
  const newText = Array.from({ length: 600 }, (_, i) => `new_${i}`).join('\n') + '\n';
  const diff = reviewDiffFile(
    { path: 'big.txt', kind: 'update', added: 600, removed: 600, binary: false },
    { baseText: oldText, baseExists: true, text: newText, exists: true, binary: false, truncated: false },
  );
  assert.equal(diff.hunks.length, 1);
  assert.equal(diff.adds, 600);
  assert.equal(diff.dels, 600);
  assert.equal(diff.hunks[0]!.lines[0]!.kind, 'del');
  assert.equal(diff.hunks[0]!.lines[600]!.kind, 'add');
});

test('15. diffLineWords highlights identifiers and CJK words while suppressing low-similarity pairs', () => {
  const idOld = 'const totalCount = computeTotal(items);';
  const idNew = 'const itemCount = computeTotal(items);';
  const idRes = diffLineWords(idOld, idNew);
  assert.deepEqual(slice(idOld, idRes.old), ['totalCount']);
  assert.deepEqual(slice(idNew, idRes.new), ['itemCount']);

  const cjkOld = 'return "显示旧的 worktree 变更，共 3 项";';
  const cjkNew = 'return "显示新的 worktree 差异，共 12 项";';
  const cjkRes = diffLineWords(cjkOld, cjkNew);
  assert.deepEqual(slice(cjkOld, cjkRes.old), ['旧', '变更', '3']);
  assert.deepEqual(slice(cjkNew, cjkRes.new), ['新', '差异', '12']);

  assert.deepEqual(
    diffLineWords('    const user = await fetchAccount(id);', '    return renderError("not found", 404);'),
    { old: [], new: [] },
  );
});

test('16. hunkWordDiffs, overlayRanges, and renderDiffSpans preserve token styles and escape HTML', () => {
  const tokens = [
    { text: 'foo', style: 'color:#111' },
    { text: '.', style: 'color:#222' },
    { text: '<bar>', style: 'color:#333' },
  ];
  const spans = overlayRanges(tokens, [{ start: 1, end: 6 }]);
  assert.deepEqual(spans, [
    { text: 'f', style: 'color:#111', changed: false },
    { text: 'oo', style: 'color:#111', changed: true },
    { text: '.', style: 'color:#222', changed: true },
    { text: '<b', style: 'color:#333', changed: true },
    { text: 'ar>', style: 'color:#333', changed: false },
  ]);
  const html = renderDiffSpans(spans, 'add');
  assert.ok(html.includes('<mark class="diff-word-add" style="color:#333">&lt;b</mark>'));
  assert.equal(html.replace(/<[^>]+>/g, ''), escapeHtml('foo.<bar>'));

  const [file] = parsePatch('diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1,3 +1,4 @@\n keep\n-const a = oldName;\n+const a = newName;\n+const extra = 1;\n');
  const diffs = hunkWordDiffs(file!.hunks);
  const [ctx, del, add, extra] = file!.hunks[0]!.lines;
  assert.equal(diffs.has(ctx!), false);
  assert.equal(diffs.has(extra!), false);
  assert.deepEqual(slice(del!.text, diffs.get(del!)!), ['oldName']);
  assert.deepEqual(slice(add!.text, diffs.get(add!)!), ['newName']);
});
