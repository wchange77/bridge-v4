import { createDiffIndex, scanDiff, type DiffHeading, type DiffSource } from './diff-index.ts';

export function setupDiffNavigation(jump: (line: number) => void) {
  const panel = document.querySelector<HTMLDetailsElement>('#diff-nav')!;
  const files = panel.querySelector<HTMLSelectElement>('#diff-files')!;
  const find = panel.querySelector<HTMLInputElement>('#diff-search')!;
  const status = panel.querySelector<HTMLElement>('#diff-nav-status')!;
  const previous = panel.querySelector<HTMLButtonElement>('#diff-previous')!;
  const next = panel.querySelector<HTMLButtonElement>('#diff-next')!;
  let source: DiffSource | undefined;
  let controller: AbortController | undefined;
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
  files.onchange = () => { if (files.value) jump(Number(files.value)); };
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
    },
    open() { panel.open = true; find.focus(); },
  };
}
