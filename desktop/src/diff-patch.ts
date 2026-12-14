// Adapted from Trizano by 1molchuan (with author permission).
// Zero-dependency Git patch parser, Myers line diff, single-hunk patch builder, and word-level diff overlay.

import { splitRawLines } from './hunks.ts';

export interface DiffLine {
  kind: 'add' | 'del' | 'ctx';
  old?: number;
  new?: number;
  text: string;
  /** The patch marked the line "\ No newline at end of file". */
  noNewline?: true;
}

export interface DiffHunk {
  header: string;
  lines: DiffLine[];
  /** The hunk as the patch wrote it, including "\ No newline at end of file" markers. */
  raw: string;
}

export type FileChangeKind = 'modified' | 'added' | 'deleted' | 'renamed';

export interface DiffFile {
  path: string;
  fromPath?: string;
  change: FileChangeKind;
  /** The lines before the file's first hunk as the patch wrote them: names, modes, renames. */
  header: string;
  binary: boolean;
  truncated?: true;
  hunks: DiffHunk[];
  adds: number;
  dels: number;
}

export interface PatchChangeInput {
  path: string;
  kind: 'add' | 'update' | 'delete';
  unifiedDiff: string;
}

export interface SessionEditItem {
  status: 'completed' | 'failed' | 'canceled';
  changes: readonly PatchChangeInput[];
}

export interface ReviewFileInput {
  path: string;
  kind: 'add' | 'update' | 'delete';
  added: number;
  removed: number;
  binary: boolean;
  /** Current on-disk SHA-256 hex digest (or `"absent"` when deleted on disk). */
  sha256?: string;
  /** Current baseline SHA-256 hex digest (or `"absent"` when absent in baseline). */
  base_sha256?: string;
}

export interface ReviewFileContent {
  baseText: string;
  baseExists: boolean;
  text: string;
  exists: boolean;
  binary: boolean;
  truncated: boolean;
}

/**
 * Splits a patch into files. Takes git's "diff --git" sections, combined
 * "diff --cc" / "diff --combined" ones (merges), and bare "--- / +++" sections.
 * A hunk's lines are counted off its header, so a deleted line reading "-- x"
 * is never mistaken for a file header.
 */
export function parsePatch(patch: string): DiffFile[] {
  const files: DiffFile[] = [];
  let file: DiffFile | undefined;
  let hunk: DiffHunk | undefined;
  let combined = false;
  let oldLine = 0;
  let newLine = 0;
  let oldLeft = 0;
  let newLeft = 0;

  const start = (path: string, isCombined = false) => {
    file = { path, change: 'modified', header: '', binary: false, hunks: [], adds: 0, dels: 0 };
    files.push(file);
    hunk = undefined;
    combined = isCombined;
  };
  const inHunk = (line: string) => (combined ? /^[ +-]{2}/.test(line) : oldLeft > 0 || newLeft > 0);

  for (const line of patch.split('\n')) {
    if (hunk && (inHunk(line) || line.startsWith('\\'))) {
      hunk.raw += `${line}\n`;
      if (line.startsWith('\\')) {
        const last = hunk.lines.at(-1);
        if (last) last.noNewline = true;
        continue;
      }
      const width = combined ? 2 : 1;
      const signs = line.slice(0, width);
      const text = line.slice(width);
      if (signs.includes('+')) {
        hunk.lines.push({ kind: 'add', new: newLine++, text });
        newLeft--;
        file!.adds++;
      } else if (signs.includes('-')) {
        hunk.lines.push({ kind: 'del', old: oldLine++, text });
        oldLeft--;
        file!.dels++;
      } else {
        hunk.lines.push({ kind: 'ctx', old: oldLine++, new: newLine++, text });
        oldLeft--;
        newLeft--;
      }
      continue;
    }
    if (line.startsWith('diff --git ')) {
      start(gitHeaderPath(line.slice('diff --git '.length)));
    } else if (line.startsWith('diff --cc ') || line.startsWith('diff --combined ')) {
      start(unquote(line.slice(line.indexOf(' ', 5) + 1)), true);
    } else if (line.startsWith('--- ') && (!file || file.hunks.length > 0)) {
      start(stripPrefix(unquote(trimTab(line.slice(4)))));
      if (line === '--- /dev/null') file!.change = 'added';
    } else if (!file) {
      continue;
    } else if (line.startsWith('@@')) {
      const spans = hunkSpans(line);
      if (!spans) {
        hunk = undefined;
        continue;
      }
      const [from, to] = spans;
      [oldLine, oldLeft, newLine, newLeft] = [from.start, from.count, to.start, to.count];
      hunk = { header: line, lines: [], raw: `${line}\n` };
      file.hunks.push(hunk);
    } else if (line.startsWith('new file mode')) {
      file.change = 'added';
    } else if (line.startsWith('deleted file mode')) {
      file.change = 'deleted';
    } else if (line.startsWith('rename from ')) {
      file.change = 'renamed';
      file.fromPath = unquote(line.slice('rename from '.length));
    } else if (line.startsWith('rename to ')) {
      file.path = unquote(line.slice('rename to '.length));
    } else if (line.startsWith('Binary files ') || line === 'GIT binary patch') {
      file.binary = true;
    } else if (line === '--- /dev/null') {
      file.change = 'added';
    } else if (line === '+++ /dev/null') {
      file.change = 'deleted';
    } else if (line.startsWith('+++ ') && file.change !== 'renamed') {
      file.path = stripPrefix(unquote(trimTab(line.slice(4))));
    }
    if (line && file!.hunks.length === 0) file!.header += `${line}\n`;
  }
  return files;
}

/** Splits a git patch into per-file sections ("diff --git", "diff --cc", "diff --combined"). */
export function patchSections(patch: string): string[] {
  return patch.split(/^(?=diff --(?:git|cc|combined) )/m).filter(Boolean);
}

type Span = { start: number; count: number };

function hunkSpans(header: string): [Span, Span] | undefined {
  const spans = /^@+ (.*?) @+/.exec(header)?.[1]?.split(' ') ?? [];
  const from = parseRange(spans.find((s) => s.startsWith('-')));
  let plusSpan: string | undefined;
  for (let i = spans.length - 1; i >= 0; i--) {
    if (spans[i]!.startsWith('+')) {
      plusSpan = spans[i];
      break;
    }
  }
  const to = parseRange(plusSpan);
  return from && to ? [from, to] : undefined;
}

function parseRange(span: string | undefined): Span | undefined {
  const m = span && /^[-+](\d+)(?:,(\d+))?$/.exec(span);
  return m ? { start: Number(m[1]), count: m[2] === undefined ? 1 : Number(m[2]) } : undefined;
}

function gitHeaderPath(rest: string): string {
  if (rest.startsWith('"')) return stripPrefix(unquote(rest.slice(0, rest.indexOf('" ') + 1)));
  return rest.slice(2, 2 + (rest.length - 5) / 2);
}

function trimTab(s: string): string {
  return s.endsWith('\t') ? s.slice(0, -1) : s;
}

function stripPrefix(path: string): string {
  return path.startsWith('a/') || path.startsWith('b/') ? path.slice(2) : path;
}

const ESCAPES: Record<string, number> = { n: 10, t: 9, r: 13, a: 7, b: 8, f: 12, v: 11, '"': 34, '\\': 92 };

/** Decodes git C-quoted paths (including octal UTF-8 byte escapes for Chinese/non-ASCII filenames). */
export function unquote(s: string): string {
  if (!s.startsWith('"') || !s.endsWith('"') || s.length < 2) return s;
  const bytes: number[] = [];
  const encoder = new TextEncoder();
  for (let i = 1; i < s.length - 1; i++) {
    if (s[i] !== '\\') {
      bytes.push(...encoder.encode(s[i]));
    } else if (i + 3 < s.length - 1 && /[0-7]{3}/.test(s.slice(i + 1, i + 4))) {
      bytes.push(parseInt(s.slice(i + 1, i + 4), 8));
      i += 3;
    } else {
      const next = s[++i];
      if (next !== undefined) {
        bytes.push(ESCAPES[next] ?? next.charCodeAt(0));
      }
    }
  }
  return new TextDecoder().decode(new Uint8Array(bytes));
}

/** Side-by-side rows: context on both sides, each run of deletions paired in order with following additions. */
export function splitRows(h: DiffHunk): { left?: DiffLine; right?: DiffLine }[] {
  const rows: { left?: DiffLine; right?: DiffLine }[] = [];
  let dels: DiffLine[] = [];
  let adds: DiffLine[] = [];
  const flush = () => {
    for (let i = 0; i < Math.max(dels.length, adds.length); i++) rows.push({ left: dels[i], right: adds[i] });
    dels = [];
    adds = [];
  };
  for (const line of h.lines) {
    if (line.kind === 'ctx') {
      flush();
      rows.push({ left: line, right: line });
    } else if (line.kind === 'del') {
      if (adds.length > 0) flush();
      dels.push(line);
    } else {
      adds.push(line);
    }
  }
  flush();
  return rows;
}

const SIGN = { add: '+', del: '-', ctx: ' ' } as const;
const NO_NEWLINE = '\n\\ No newline at end of file';

/** Single-hunk unified patch preserving file header ("new file mode", renames) and "\ No newline" markers. */
export function hunkPatch(file: DiffFile, hunk: DiffHunk): string {
  return file.header + hunk.raw;
}

/** Returns both old and new paths when unstaging a renamed file, or `[file.path]` otherwise. */
export function unstagePathsFor(file: Pick<DiffFile, 'path' | 'fromPath' | 'change'>): string[] {
  if (file.change === 'renamed' && file.fromPath && file.fromPath !== file.path) {
    return [file.fromPath, file.path];
  }
  return [file.path];
}

/** Formats a single file change into a bare patch section (handles full diff, bare hunk, or raw added file content). */
export function patchOf(c: PatchChangeInput): string {
  const diff = c.unifiedDiff;
  if (diff === '') return '';
  if (/^(---|diff) /.test(diff)) return diff;
  if (diff.startsWith('@@ ')) return `--- a/${c.path}\n+++ b/${c.path}\n${diff}`;
  const lines = diff.replace(/\n$/, '').split('\n');
  return `--- /dev/null\n+++ b/${c.path}\n@@ -0,0 +1,${lines.length} @@\n${lines.map((l) => `+${l}`).join('\n')}\n`;
}

/** Merges a session's completed file changes by path in order, omitting failed or canceled edits. */
export function sessionPatch(items: readonly SessionEditItem[]): string {
  const byPath = new Map<string, { kinds: PatchChangeInput['kind'][]; hunks: DiffHunk[] }>();
  for (const it of items) {
    if (it.status === 'failed' || it.status === 'canceled') continue;
    for (const c of it.changes) {
      const entry = byPath.get(c.path) ?? { kinds: [], hunks: [] };
      entry.kinds.push(c.kind);
      entry.hunks.push(...parsePatch(patchOf(c)).flatMap((f) => f.hunks));
      byPath.set(c.path, entry);
    }
  }
  return [...byPath]
    .map(([path, { kinds, hunks }]) => {
      const from = kinds[0] === 'add' ? '/dev/null' : `a/${path}`;
      const to = kinds.at(-1) === 'delete' ? '/dev/null' : `b/${path}`;
      const body = hunks
        .map((h) => [h.header, ...h.lines.map((l) => SIGN[l.kind] + l.text + (l.noNewline ? NO_NEWLINE : ''))].join('\n'))
        .join('\n');
      return `diff --git a/${path} b/${path}\n--- ${from}\n+++ ${to}\n${body}\n`;
    })
    .join('');
}

export function diffAnnotationId(path: string, line: number): string {
  return `diff:${path}:${line}`;
}

export function diffAnnotationLine(id: string): { path: string; line: number } | undefined {
  const m = /^diff:(.+):(\d+)$/.exec(id);
  return m ? { path: m[1]!, line: Number(m[2]) } : undefined;
}

const CONTEXT_LINES = 3;
/** Edit distance cap for Myers diff; past this, the changed middle degrades to one replace block. */
export const MYERS_MAX_D = 1000;

function myersOps(n: number, m: number, same: (i: number, j: number) => boolean): ('ctx' | 'del' | 'add')[] {
  const maxD = Math.min(n + m, MYERS_MAX_D);
  const off = maxD;
  const v = new Int32Array(2 * maxD + 1);
  const trace: Int32Array[] = [];

  for (let d = 0; d <= maxD; d++) {
    trace.push(v.slice(off - d, off + d + 1));
    for (let k = -d; k <= d; k += 2) {
      let x = k === -d || (k !== d && v[off + k - 1]! < v[off + k + 1]!) ? v[off + k + 1]! : v[off + k - 1]! + 1;
      let y = x - k;
      while (x < n && y < m && same(x, y)) {
        x++;
        y++;
      }
      v[off + k] = x;
      if (x === n && y === m) {
        const ops: ('ctx' | 'del' | 'add')[] = [];
        for (let step = d; step > 0; step--) {
          const snap = trace[step]!;
          const diag = x - y;
          const prevK = diag === -step || (diag !== step && snap[diag - 1 + step]! < snap[diag + 1 + step]!) ? diag + 1 : diag - 1;
          const prevX = snap[prevK + step]!;
          const prevY = prevX - prevK;
          while (x > prevX && y > prevY) {
            ops.push('ctx');
            x--;
            y--;
          }
          ops.push(x === prevX ? 'add' : 'del');
          x = prevX;
          y = prevY;
        }
        while (x > 0 && y > 0) {
          ops.push('ctx');
          x--;
          y--;
        }
        const ordered: ('ctx' | 'del' | 'add')[] = [];
        for (let i = ops.length - 1; i >= 0; i--) ordered.push(ops[i]!);
        return ordered;
      }
    }
  }
  return [...Array<'del'>(n).fill('del'), ...Array<'add'>(m).fill('add')];
}

function diffTextLines(baseText: string, text: string): DiffLine[] {
  const a = splitRawLines(baseText);
  const b = splitRawLines(text);
  const same = (i: number, j: number) => a[i]!.text === b[j]!.text && a[i]!.eol === b[j]!.eol;

  let prefix = 0;
  const minLen = Math.min(a.length, b.length);
  while (prefix < minLen && same(prefix, prefix)) prefix++;

  let suffix = 0;
  while (suffix < minLen - prefix && same(a.length - 1 - suffix, b.length - 1 - suffix)) suffix++;

  const aMid = a.length - prefix - suffix;
  const bMid = b.length - prefix - suffix;
  const midOps: ('ctx' | 'del' | 'add')[] =
    aMid === 0
      ? Array<'add'>(bMid).fill('add')
      : bMid === 0
        ? Array<'del'>(aMid).fill('del')
        : myersOps(aMid, bMid, (i, j) => same(prefix + i, prefix + j));

  const out: DiffLine[] = [];
  let ai = 0;
  let bi = 0;
  const push = (kind: 'ctx' | 'del' | 'add') => {
    if (kind === 'ctx') {
      const noNewline = a[ai]!.eol === '' || b[bi]!.eol === '';
      out.push({ kind: 'ctx', old: ai + 1, new: bi + 1, text: a[ai]!.text, ...(noNewline ? { noNewline: true } : {}) });
      ai++;
      bi++;
    } else if (kind === 'del') {
      const noNewline = a[ai]!.eol === '';
      out.push({ kind: 'del', old: ai + 1, text: a[ai]!.text, ...(noNewline ? { noNewline: true } : {}) });
      ai++;
    } else {
      const noNewline = b[bi]!.eol === '';
      out.push({ kind: 'add', new: bi + 1, text: b[bi]!.text, ...(noNewline ? { noNewline: true } : {}) });
      bi++;
    }
  };
  for (let i = 0; i < prefix; i++) push('ctx');
  for (const op of midOps) push(op);
  for (let i = 0; i < suffix; i++) push('ctx');
  return out;
}

function groupHunks(all: DiffLine[]): DiffHunk[] {
  const ranges: [number, number][] = [];
  for (let i = 0; i < all.length; i++) {
    if (all[i]!.kind === 'ctx') continue;
    const start = Math.max(0, i - CONTEXT_LINES);
    const end = Math.min(all.length - 1, i + CONTEXT_LINES);
    const last = ranges.at(-1);
    if (last && start <= last[1] + 1) last[1] = end;
    else ranges.push([start, end]);
  }
  return ranges.map(([start, end]) => {
    const lines = all.slice(start, end + 1);
    let oldCount = 0;
    let newCount = 0;
    let oldStart = 0;
    let newStart = 0;
    for (const l of lines) {
      if (l.old !== undefined) {
        if (oldCount === 0) oldStart = l.old;
        oldCount++;
      }
      if (l.new !== undefined) {
        if (newCount === 0) newStart = l.new;
        newCount++;
      }
    }
    const header = `@@ -${oldStart},${oldCount} +${newStart},${newCount} @@`;
    const raw = `${[header, ...lines.map((l) => SIGN[l.kind] + l.text + (l.noNewline ? NO_NEWLINE : ''))].join('\n')}\n`;
    return { header, lines, raw };
  });
}

function reviewChange(file: Pick<ReviewFileInput, 'kind'>, content: Pick<ReviewFileContent, 'baseExists' | 'exists'>): FileChangeKind {
  if (!content.baseExists && content.exists) return 'added';
  if (content.baseExists && !content.exists) return 'deleted';
  if (file.kind === 'add') return 'added';
  if (file.kind === 'delete') return 'deleted';
  return 'modified';
}

/** Converts a review file's baseline and current texts into a DiffFile with Myers D=1000 fallback. */
export function reviewDiffFile(file: ReviewFileInput, content: ReviewFileContent): DiffFile {
  const change = reviewChange(file, content);
  if (file.binary || content.binary) {
    return { path: file.path, change, header: '', binary: true, hunks: [], adds: 0, dels: 0 };
  }
  if (content.truncated) {
    return { path: file.path, change, header: '', binary: false, truncated: true, hunks: [], adds: file.added, dels: file.removed };
  }
  const all = diffTextLines(content.baseExists ? content.baseText : '', content.exists ? content.text : '');
  const hunks = groupHunks(all);
  let adds = 0;
  let dels = 0;
  for (const l of all) {
    if (l.kind === 'add') adds++;
    else if (l.kind === 'del') dels++;
  }
  return { path: file.path, change, header: '', binary: false, hunks, adds, dels };
}

// ---------- Word-level diff & token overlay ----------

export interface CharRange {
  start: number;
  end: number;
}

export interface HighlightToken {
  text: string;
  style: string;
}

export interface DiffSpan {
  text: string;
  style: string;
  changed: boolean;
}

interface WordToken {
  text: string;
  start: number;
  end: number;
  ws: boolean;
}

const TOKEN_RE = /[A-Za-z_$][A-Za-z0-9_$]*|\d+|\s+|./gu;
const WS_RE = /^\s+$/;
const MIN_SIMILARITY = 0.4;
const MAX_DP_CELLS = 20_000;

export function escapeHtml(text: string): string {
  return text
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function tokenizeWords(text: string): WordToken[] {
  const out: WordToken[] = [];
  for (const m of text.matchAll(TOKEN_RE)) {
    const tok = m[0];
    out.push({ text: tok, start: m.index, end: m.index + tok.length, ws: WS_RE.test(tok) });
  }
  return out;
}

function unmatchedRanges(tokens: readonly WordToken[], match: Uint8Array): CharRange[] {
  const ranges: CharRange[] = [];
  for (let i = 0; i < tokens.length; i++) {
    if (match[i]) continue;
    const { start, end } = tokens[i]!;
    const prev = ranges.at(-1);
    if (prev && prev.end === start) prev.end = end;
    else ranges.push({ start, end });
  }
  return ranges;
}

/** Word-level changed character ranges for paired old/new lines; suppressed when Dice similarity < 0.4. */
export function diffLineWords(oldText: string, newText: string): { old: CharRange[]; new: CharRange[] } {
  if (oldText === newText) return { old: [], new: [] };
  const a = tokenizeWords(oldText);
  const b = tokenizeWords(newText);

  let pre = 0;
  const minLen = Math.min(a.length, b.length);
  while (pre < minLen && a[pre]!.text === b[pre]!.text) pre++;
  let suf = 0;
  while (suf < minLen - pre && a[a.length - 1 - suf]!.text === b[b.length - 1 - suf]!.text) suf++;

  const aMid = a.length - pre - suf;
  const bMid = b.length - pre - suf;
  if (aMid * bMid > MAX_DP_CELLS) return { old: [], new: [] };

  const aMatch = new Uint8Array(a.length);
  const bMatch = new Uint8Array(b.length);
  for (let i = 0; i < pre; i++) aMatch[i] = bMatch[i] = 1;
  for (let i = 0; i < suf; i++) aMatch[a.length - 1 - i] = bMatch[b.length - 1 - i] = 1;

  if (aMid > 0 && bMid > 0) {
    const cols = bMid + 1;
    const dp = new Int32Array((aMid + 1) * cols);
    for (let i = aMid - 1; i >= 0; i--) {
      const row = i * cols;
      const next = row + cols;
      const at = a[pre + i]!.text;
      for (let j = bMid - 1; j >= 0; j--) {
        dp[row + j] = at === b[pre + j]!.text ? dp[next + j + 1]! + 1 : Math.max(dp[next + j]!, dp[row + j + 1]!);
      }
    }
    let i = 0;
    let j = 0;
    while (i < aMid && j < bMid) {
      if (a[pre + i]!.text === b[pre + j]!.text) {
        aMatch[pre + i] = 1;
        bMatch[pre + j] = 1;
        i++;
        j++;
      } else if (dp[(i + 1) * cols + j]! >= dp[i * cols + j + 1]!) {
        i++;
      } else {
        j++;
      }
    }
  }

  let matched = 0;
  let totalA = 0;
  let totalB = 0;
  for (let i = 0; i < a.length; i++) {
    if (a[i]!.ws) continue;
    const len = a[i]!.text.length;
    totalA += len;
    if (aMatch[i]) matched += len;
  }
  for (let j = 0; j < b.length; j++) {
    if (!b[j]!.ws) totalB += b[j]!.text.length;
  }
  const total = totalA + totalB;
  if (total === 0 || (2 * matched) / total < MIN_SIMILARITY) return { old: [], new: [] };

  return { old: unmatchedRanges(a, aMatch), new: unmatchedRanges(b, bMatch) };
}

/** Word-diff ranges per line for every paired deletion/addition run across hunks. */
export function hunkWordDiffs(hunks: readonly DiffHunk[]): Map<DiffLine, CharRange[]> {
  const map = new Map<DiffLine, CharRange[]>();
  for (const hunk of hunks) {
    for (const { left, right } of splitRows(hunk)) {
      if (left?.kind !== 'del' || right?.kind !== 'add') continue;
      const diff = diffLineWords(left.text, right.text);
      if (diff.old.length > 0) map.set(left, diff.old);
      if (diff.new.length > 0) map.set(right, diff.new);
    }
  }
  return map;
}

/** Splits syntax tokens along changed character ranges while keeping each token's foreground style. */
export function overlayRanges(tokens: readonly HighlightToken[], ranges: readonly CharRange[]): DiffSpan[] {
  if (ranges.length === 0) return tokens.map((t) => ({ ...t, changed: false }));
  const out: DiffSpan[] = [];
  let pos = 0;
  let r = 0;
  for (const token of tokens) {
    let off = 0;
    const tokEnd = pos + token.text.length;
    while (off < token.text.length) {
      const abs = pos + off;
      while (r < ranges.length && ranges[r]!.end <= abs) r++;
      const cur = ranges[r];
      if (!cur || cur.start >= tokEnd) {
        out.push({ text: token.text.slice(off), style: token.style, changed: false });
        break;
      }
      if (abs < cur.start) {
        const cut = cur.start - pos;
        out.push({ text: token.text.slice(off, cut), style: token.style, changed: false });
        off = cut;
      } else {
        const cut = Math.min(cur.end, tokEnd) - pos;
        out.push({ text: token.text.slice(off, cut), style: token.style, changed: true });
        off = cut;
      }
    }
    pos = tokEnd;
  }
  return out;
}

/** Renders overlaid diff spans to safe escaped HTML with <mark> on changed ranges. */
export function renderDiffSpans(spans: readonly DiffSpan[], kind: 'add' | 'del'): string {
  const cls = kind === 'add' ? 'diff-word-add' : 'diff-word-del';
  return spans
    .map((s) => {
      const text = escapeHtml(s.text);
      if (s.changed) return s.style ? `<mark class="${cls}" style="${escapeHtml(s.style)}">${text}</mark>` : `<mark class="${cls}">${text}</mark>`;
      return s.style ? `<span style="${escapeHtml(s.style)}">${text}</span>` : text;
    })
    .join('');
}
