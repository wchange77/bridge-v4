// Adapted from Trizano by 1molchuan (with author permission).
// Pure text transformations and line-edit builders for accepting or rejecting individual diff hunks.

export type EditorMode = 'normal' | 'review' | 'review-new' | 'disk-diff';

/** Chooses which editor widget shows a file: disk-conflict diff, inline review diff, new-file review, or plain editor. */
export function resolveEditorMode(opts: {
  viewingDiskDiff: boolean;
  hasDiskText: boolean;
  reviewing: boolean;
  hasBaseModel: boolean;
  baseExists: boolean;
}): EditorMode {
  if (opts.viewingDiskDiff && opts.hasDiskText) return 'disk-diff';
  if (!opts.reviewing || !opts.hasBaseModel) return 'normal';
  return opts.baseExists ? 'review' : 'review-new';
}

export interface HunkChange {
  readonly originalStartLineNumber: number;
  readonly originalEndLineNumber: number;
  readonly modifiedStartLineNumber: number;
  readonly modifiedEndLineNumber: number;
}

export interface LineEditRange {
  startLineNumber: number;
  startColumn: number;
  endLineNumber: number;
  endColumn: number;
  text: string;
}

export interface LineModelLike {
  getEOL(): string;
  getLineCount(): number;
  getLineMaxColumn(lineNumber: number): number;
  getValueInRange(range: {
    startLineNumber: number;
    startColumn: number;
    endLineNumber: number;
    endColumn: number;
  }): string;
}

export type LineEol = '' | '\n' | '\r\n';

export interface RawLine {
  readonly text: string;
  readonly eol: LineEol;
}

/** Splits text into lines while retaining each line's exact terminator (`\r\n`, `\n`, or `''`). */
export function splitRawLines(text: string): RawLine[] {
  if (text === '') return [];
  const out: RawLine[] = [];
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === '\n') {
      if (i > start && text[i - 1] === '\r') {
        out.push({ text: text.slice(start, i - 1), eol: '\r\n' });
      } else {
        out.push({ text: text.slice(start, i), eol: '\n' });
      }
      start = i + 1;
    }
  }
  if (start < text.length) {
    out.push({ text: text.slice(start), eol: '' });
  }
  return out;
}

/** Joins `RawLine[]` back to the exact byte-for-byte text. */
export function joinRawLines(lines: readonly RawLine[]): string {
  return lines.map((line) => line.text + line.eol).join('');
}

/** Detects whether text uses CRLF (`\r\n`) or LF (`\n`). */
export function detectEol(text: string): '\r\n' | '\n' {
  return text.includes('\r\n') ? '\r\n' : '\n';
}

function applyLinePatch(
  targetText: string,
  targetStart: number,
  targetEnd: number,
  sourceText: string,
  sourceStart: number,
  sourceEnd: number,
): string {
  const targetLines = splitRawLines(targetText);
  const sourceLines = splitRawLines(sourceText);
  const replacement: RawLine[] = sourceEnd === 0
    ? []
    : sourceLines.slice(sourceStart - 1, sourceEnd).map((line) => ({ ...line }));

  if (targetEnd === 0) {
    if (targetStart > 0 && targetStart === targetLines.length && replacement.length > 0) {
      const prev = targetLines[targetStart - 1];
      if (prev && prev.eol === '') {
        const inherited = (sourceStart >= 2 ? sourceLines[sourceStart - 2]?.eol : '') || detectEol(targetText);
        targetLines[targetStart - 1] = { text: prev.text, eol: inherited };
      }
    }
    if (targetStart === 0 && targetLines.length > 0 && replacement.length > 0) {
      const tail = replacement[replacement.length - 1]!;
      if (tail.eol === '') {
        replacement[replacement.length - 1] = { text: tail.text, eol: detectEol(targetText) };
      }
    }
    targetLines.splice(targetStart, 0, ...replacement);
    return joinRawLines(targetLines);
  }

  const origLen = targetLines.length;
  if (sourceEnd === 0) {
    targetLines.splice(targetStart - 1, targetEnd - targetStart + 1);
    if (targetEnd === origLen && targetStart > 1) {
      const prevAfter = targetLines[targetStart - 2];
      const sourceAnchor = sourceStart > 0 ? sourceLines[sourceStart - 1] : undefined;
      if (prevAfter && sourceAnchor && sourceAnchor.eol === '') {
        targetLines[targetStart - 2] = { text: prevAfter.text, eol: '' };
      }
    }
    return joinRawLines(targetLines);
  }

  if (targetEnd < origLen && replacement.length > 0) {
    const tail = replacement[replacement.length - 1]!;
    if (tail.eol === '') {
      const targetTailEol = targetLines[targetEnd - 1]?.eol || detectEol(targetText);
      replacement[replacement.length - 1] = { text: tail.text, eol: targetTailEol };
    }
  }
  targetLines.splice(targetStart - 1, targetEnd - targetStart + 1, ...replacement);
  return joinRawLines(targetLines);
}

/** Returns the updated baseline text after accepting one hunk from modifiedText (1-based closed lines; end === 0 is an anchor). */
export function acceptHunk(originalText: string, modifiedText: string, change: HunkChange): string {
  return applyLinePatch(
    originalText,
    change.originalStartLineNumber,
    change.originalEndLineNumber,
    modifiedText,
    change.modifiedStartLineNumber,
    change.modifiedEndLineNumber,
  );
}

/** Returns the updated modified text after rejecting one hunk back to originalText (1-based closed lines; end === 0 is an anchor). */
export function rejectHunk(originalText: string, modifiedText: string, change: HunkChange): string {
  return applyLinePatch(
    modifiedText,
    change.modifiedStartLineNumber,
    change.modifiedEndLineNumber,
    originalText,
    change.originalStartLineNumber,
    change.originalEndLineNumber,
  );
}

/** Reads lines start..end from a line model; end === 0 means an empty range. */
export function readLinesText(model: LineModelLike, start: number, end: number): string | null {
  if (end === 0) return null;
  return model.getValueInRange({
    startLineNumber: start,
    startColumn: 1,
    endLineNumber: end,
    endColumn: model.getLineMaxColumn(end),
  });
}

/** Builds a line-range edit that replaces lines start..end with text (null deletes them). */
export function replaceLinesEdit(
  model: LineModelLike,
  start: number,
  end: number,
  text: string | null,
): LineEditRange {
  const eol = model.getEOL();
  if (end === 0) {
    if (start === 0) {
      return { startLineNumber: 1, startColumn: 1, endLineNumber: 1, endColumn: 1, text: (text ?? '') + eol };
    }
    const col = model.getLineMaxColumn(start);
    return { startLineNumber: start, startColumn: col, endLineNumber: start, endColumn: col, text: eol + (text ?? '') };
  }
  if (text !== null) {
    return {
      startLineNumber: start,
      startColumn: 1,
      endLineNumber: end,
      endColumn: model.getLineMaxColumn(end),
      text,
    };
  }
  if (end < model.getLineCount()) {
    return { startLineNumber: start, startColumn: 1, endLineNumber: end + 1, endColumn: 1, text: '' };
  }
  if (start > 1) {
    return {
      startLineNumber: start - 1,
      startColumn: model.getLineMaxColumn(start - 1),
      endLineNumber: end,
      endColumn: model.getLineMaxColumn(end),
      text: '',
    };
  }
  return {
    startLineNumber: 1,
    startColumn: 1,
    endLineNumber: end,
    endColumn: model.getLineMaxColumn(end),
    text: '',
  };
}

/** Hunk-level git staging is disabled when `-w` (ignoreWhitespace) is active or file is binary/truncated. */
export function canStageHunk(opts: {
  ignoreWhitespace?: boolean;
  binary?: boolean;
  truncated?: boolean;
}): boolean {
  return !opts.ignoreWhitespace && !opts.binary && !opts.truncated;
}
