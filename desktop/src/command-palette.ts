import { rankCommands } from './palette-match.ts';

export interface Command {
  label: string;
  keywords?: string;
  run(): void;
}

export function setupPalette(
  present: (id: string) => Promise<boolean>,
  source: (query: string) => Command[],
  prefetch: (signal: AbortSignal, refresh: () => void) => void,
) {
  const modal = document.querySelector<HTMLDialogElement>('#palette')!;
  const query = modal.querySelector<HTMLInputElement>('#palette-query')!;
  const results = modal.querySelector<HTMLUListElement>('#palette-results')!;
  const status = modal.querySelector<HTMLElement>('#palette-status')!;
  let visible: Command[] = [];
  let index = 0;
  let opening = false;

  function select(next: number, scroll = false) {
    index = next;
    [...results.children].forEach((node, i) => node.setAttribute('aria-selected', String(i === index)));
    const current = results.children[index];
    if (current) {
      query.setAttribute('aria-activedescendant', current.id);
      if (scroll) current.scrollIntoView({ block:'nearest' });
    } else query.removeAttribute('aria-activedescendant');
  }

  function refresh() {
    if (!modal.open) return;
    const old = visible[index]?.label;
    visible = rankCommands(source(query.value), query.value);
    results.replaceChildren(...visible.map((item, i) => {
      const row = document.createElement('li');
      row.id = 'palette-option-' + i;
      row.setAttribute('role','option');
      row.textContent = item.label;
      row.onpointerdown = (event) => { event.preventDefault(); };
      row.onclick = () => pick(i);
      return row;
    }));
    status.textContent = visible.length ? visible.length + ' 项可打开' : '未找到匹配命令';
    select(Math.max(0,visible.findIndex((item) => item.label === old)));
  }

  function pick(position: number) {
    if (visible[position]) modal.close(String(position));
  }

  async function open() {
    if (opening || document.querySelector('dialog.approval[open]')) return;
    opening = true;
    query.value = '';
    visible = [];
    index = 0;
    const session = new AbortController();
    const closed = present('palette');
    refresh();
    prefetch(session.signal, refresh);
    await closed;
    session.abort();
    const action = visible[Number.parseInt(modal.returnValue,10)];
    visible = [];
    results.replaceChildren();
    opening = false;
    action?.run();
  }

  query.oninput = refresh;
  query.onkeydown = (event) => {
    if (event.isComposing) return;
    if (event.key === 'Enter') { event.preventDefault(); pick(index); }
    if (visible.length && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault();
      select((index + (event.key === 'ArrowDown' ? 1 : visible.length-1)) % visible.length, true);
    }
  };
  modal.querySelector<HTMLButtonElement>('#palette-close')!.onclick = () => modal.close();
  document.querySelector<HTMLButtonElement>('#palette-open')!.onclick = () => { void open(); };
  document.addEventListener('keydown', (event) => {
    if (event.isComposing || event.repeat || event.altKey || event.shiftKey || !(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== 'k') return;
    if (document.querySelector('dialog.approval[open]')) return;
    event.preventDefault();
    event.stopPropagation();
    void open();
  }, { capture:true });
}
