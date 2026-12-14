import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  acceptHunk,
  canStageHunk,
  detectEol,
  joinRawLines,
  readLinesText,
  rejectHunk,
  replaceLinesEdit,
  resolveEditorMode,
  splitRawLines,
  type HunkChange,
  type LineModelLike,
} from './hunks.ts';

function fakeModel(text: string): LineModelLike {
  const eol = detectEol(text);
  const lines = text.split(eol);
  return {
    getEOL: () => eol,
    getLineCount: () => lines.length,
    getLineMaxColumn: (lineNumber: number) => (lines[lineNumber - 1]?.length ?? 0) + 1,
    getValueInRange: ({ startLineNumber, startColumn, endLineNumber, endColumn }) => {
      if (startLineNumber === endLineNumber) {
        return (lines[startLineNumber - 1] ?? '').slice(startColumn - 1, endColumn - 1);
      }
      const out = [
        (lines[startLineNumber - 1] ?? '').slice(startColumn - 1),
        ...lines.slice(startLineNumber, endLineNumber - 1),
        (lines[endLineNumber - 1] ?? '').slice(0, endColumn - 1),
      ];
      return out.join(eol);
    },
  };
}

test('acceptHunk and rejectHunk handle modification, pure insertion, and pure deletion', () => {
  const modChange: HunkChange = {
    originalStartLineNumber: 2,
    originalEndLineNumber: 3,
    modifiedStartLineNumber: 2,
    modifiedEndLineNumber: 3,
  };
  assert.equal(acceptHunk('a\nb\nc\nd', 'a\nB1\nB2\nd', modChange), 'a\nB1\nB2\nd');
  assert.equal(rejectHunk('a\nb\nc\nd', 'a\nB1\nB2\nd', modChange), 'a\nb\nc\nd');

  const insChange: HunkChange = {
    originalStartLineNumber: 1,
    originalEndLineNumber: 0,
    modifiedStartLineNumber: 2,
    modifiedEndLineNumber: 3,
  };
  assert.equal(acceptHunk('a\nc', 'a\nb1\nb2\nc', insChange), 'a\nb1\nb2\nc');
  assert.equal(rejectHunk('a\nc', 'a\nb1\nb2\nc', insChange), 'a\nc');

  const delChange: HunkChange = {
    originalStartLineNumber: 2,
    originalEndLineNumber: 3,
    modifiedStartLineNumber: 1,
    modifiedEndLineNumber: 0,
  };
  assert.equal(acceptHunk('a\nb1\nb2\nc', 'a\nc', delChange), 'a\nc');
  assert.equal(rejectHunk('a\nb1\nb2\nc', 'a\nc', delChange), 'a\nb1\nb2\nc');
});

test('acceptHunk and rejectHunk handle start-of-file and end-of-file anchor boundaries', () => {
  const insertStart: HunkChange = {
    originalStartLineNumber: 0,
    originalEndLineNumber: 0,
    modifiedStartLineNumber: 1,
    modifiedEndLineNumber: 1,
  };
  assert.equal(acceptHunk('b\nc', 'a\nb\nc', insertStart), 'a\nb\nc');
  assert.equal(rejectHunk('b\nc', 'a\nb\nc', insertStart), 'b\nc');

  const deleteStart: HunkChange = {
    originalStartLineNumber: 1,
    originalEndLineNumber: 1,
    modifiedStartLineNumber: 0,
    modifiedEndLineNumber: 0,
  };
  assert.equal(acceptHunk('a\nb\nc', 'b\nc', deleteStart), 'b\nc');
  assert.equal(rejectHunk('a\nb\nc', 'b\nc', deleteStart), 'a\nb\nc');

  const insertEnd: HunkChange = {
    originalStartLineNumber: 2,
    originalEndLineNumber: 0,
    modifiedStartLineNumber: 3,
    modifiedEndLineNumber: 4,
  };
  assert.equal(acceptHunk('a\nb', 'a\nb\nc\nd', insertEnd), 'a\nb\nc\nd');
  assert.equal(rejectHunk('a\nb', 'a\nb\nc\nd', insertEnd), 'a\nb');

  const deleteEnd: HunkChange = {
    originalStartLineNumber: 3,
    originalEndLineNumber: 3,
    modifiedStartLineNumber: 2,
    modifiedEndLineNumber: 0,
  };
  assert.equal(acceptHunk('a\nb\nc', 'a\nb', deleteEnd), 'a\nb');
  assert.equal(rejectHunk('a\nb\nc', 'a\nb', deleteEnd), 'a\nb\nc');
});

test('per-line EOL fidelity handles CRLF, LF, mixed LF/CRLF, and trailing-newline differences byte-for-byte', () => {
  assert.equal(detectEol('a\r\nb\r\n'), '\r\n');
  assert.equal(detectEol('a\nb\n'), '\n');
  assert.equal(joinRawLines(splitRawLines('a\r\nb\nc')), 'a\r\nb\nc');

  // Trailing newline removed (`a\n` -> `a`) must update exact bytes so diff clears.
  const eofOnly: HunkChange = {
    originalStartLineNumber: 1,
    originalEndLineNumber: 1,
    modifiedStartLineNumber: 1,
    modifiedEndLineNumber: 1,
  };
  assert.equal(acceptHunk('a\n', 'a', eofOnly), 'a');
  assert.equal(rejectHunk('a\n', 'a', eofOnly), 'a\n');

  // Mixed LF and CRLF preserves exact line coordinates and every line's own terminator.
  const mixedChange: HunkChange = {
    originalStartLineNumber: 2,
    originalEndLineNumber: 2,
    modifiedStartLineNumber: 2,
    modifiedEndLineNumber: 2,
  };
  assert.equal(acceptHunk('a\r\nb\nc\r\n', 'a\r\nB\nc\r\n', mixedChange), 'a\r\nB\nc\r\n');
  assert.equal(rejectHunk('a\r\nb\nc\r\n', 'a\r\nB\nc\r\n', mixedChange), 'a\r\nb\nc\r\n');

  // Uniform CRLF file preserves CRLF on hunk accept & reject.
  assert.equal(acceptHunk('a\r\nb\r\nc\r\n', 'a\r\nB\r\nc\r\n', mixedChange), 'a\r\nB\r\nc\r\n');
  assert.equal(rejectHunk('a\r\nb\r\nc\r\n', 'a\r\nB\r\nc\r\n', mixedChange), 'a\r\nb\r\nc\r\n');

  // Explicit CRLF-to-LF line-ending change on line 2 writes exact source terminator.
  assert.equal(acceptHunk('a\r\nb\r\nc', 'a\r\nB\nc', mixedChange), 'a\r\nB\nc');
  assert.equal(rejectHunk('a\r\nb\r\nc', 'a\r\nB\nc', mixedChange), 'a\r\nb\r\nc');
});

test('resolveEditorMode, line model edit builders, and -w hunk staging guard', () => {
  assert.equal(resolveEditorMode({ viewingDiskDiff: false, hasDiskText: false, reviewing: true, hasBaseModel: true, baseExists: false }), 'review-new');
  assert.equal(resolveEditorMode({ viewingDiskDiff: false, hasDiskText: false, reviewing: true, hasBaseModel: true, baseExists: true }), 'review');
  assert.equal(resolveEditorMode({ viewingDiskDiff: false, hasDiskText: false, reviewing: false, hasBaseModel: true, baseExists: false }), 'normal');
  assert.equal(resolveEditorMode({ viewingDiskDiff: true, hasDiskText: true, reviewing: true, hasBaseModel: true, baseExists: false }), 'disk-diff');

  const model = fakeModel('alpha\r\nbeta\r\ngamma');
  assert.equal(readLinesText(model, 1, 0), null);
  assert.equal(readLinesText(model, 2, 3), 'beta\r\ngamma');
  assert.deepEqual(replaceLinesEdit(model, 0, 0, 'head'), {
    startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 1, text: 'head\r\n',
  });
  assert.deepEqual(replaceLinesEdit(model, 2, 0, 'mid'), {
    startLineNumber: 2, startColumn: 5, endLineNumber: 2, endColumn: 5, text: '\r\nmid',
  });
  assert.deepEqual(replaceLinesEdit(model, 3, 3, null), {
    startLineNumber: 2, startColumn: 5, endLineNumber: 3, endColumn: 6, text: '',
  });

  assert.equal(canStageHunk({ ignoreWhitespace: false }), true);
  assert.equal(canStageHunk({ ignoreWhitespace: true }), false);
  assert.equal(canStageHunk({ binary: true }), false);
  assert.equal(canStageHunk({ truncated: true }), false);
});
