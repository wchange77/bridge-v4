import { diffWindowRange, type DiffLine, type DiffWindow } from './workbench.ts';

export const DIFF_LINE_HEIGHT = 20;
export const DIFF_DOM_LIMIT = 60;
const BATCH = 384;

export interface DiffHeading { name: string; line: number }
export interface DiffIndex {
  files: DiffHeading[];
  hunks: (DiffHeading & { file: number })[];
  matches: number[];
}

export function displayDiffLine(text: string) {
  // shortcut: 最长展示 8192 个字符；要复制超长单行原文时从仓库读取。
  return text.length <= 8192 ? text : text.slice(0, 8192) + ' …（超长行仅预览）';
}

export function boundedDiffRange(top: number, height: number, total: number) {
  const range = diffWindowRange(top, Math.min(height, DIFF_LINE_HEIGHT * (DIFF_DOM_LIMIT - 17)), DIFF_LINE_HEIGHT, total, 8);
  return range;
}

export function createDiffIndex(): DiffIndex {
  return { files: [], hunks: [], matches: [] };
}

export function indexDiffLine(index: DiffIndex, line: number, text: string) {
  if (text.startsWith('diff --git ')) {
    const header = text.slice(11, 523);
    const target = header.lastIndexOf(' b/');
    index.files.push({ line, name: target < 0 ? header : header.slice(target + 3) });
  } else if (text.startsWith('+++ ') && index.files.length && text !== '+++ /dev/null') {
    index.files[index.files.length - 1].name = text.slice(4, 516).replace(/^b\//, '');
  } else if (text.startsWith('@@')) {
    index.hunks.push({ line, name: text.slice(0, 180), file: index.files.length - 1 });
  }
}

export interface DiffSource {
  key?: string;
  total: number;
  hash: string;
  read(start: number, limit: number): Promise<{ hash: string; start: number; lines: readonly DiffLine[] }>;
}

export function requireDiffWindow(value: unknown, start: number, limit: number): DiffWindow {
  const window = value as DiffWindow | null;
  if (!window || typeof window.hash !== 'string' || !window.hash
    || !Number.isSafeInteger(window.total_lines) || window.total_lines < 0
    || window.start !== Math.min(start, window.total_lines)
    || !Array.isArray(window.lines)
    || window.lines.length !== Math.min(limit, window.total_lines - window.start)
    || window.lines.some(line => !line || typeof line.text !== 'string'
      || !['meta', 'hunk', 'add', 'del', 'text'].includes(line.kind))) {
    throw new Error('Git 差异暂不可用');
  }
  return window;
}

export async function scanDiff(
  source: DiffSource,
  query: string,
  signal: AbortSignal,
  onProgress: (count: number, index: DiffIndex) => void = () => {},
) {
  const index = createDiffIndex();
  const needle = query.trim().toLowerCase();
  for (let offset = 0; offset < source.total;) {
    if (signal.aborted) return;
    const window = await source.read(offset, Math.min(BATCH, source.total - offset));
    if (signal.aborted || window.hash !== source.hash || window.start !== offset || !window.lines.length) return;
    for (const { text } of window.lines.slice(0, source.total - offset)) {
      indexDiffLine(index, offset, text);
      if (needle && text.toLowerCase().includes(needle)) index.matches.push(offset);
      offset += 1;
    }
    onProgress(offset, index);
    if (offset < source.total) await new Promise<void>((done) => setTimeout(done, 0));
  }
  return index;
}
