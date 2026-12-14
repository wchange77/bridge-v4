import { knob, node } from './home-dom.ts';
import { runArgs, runKey } from './home-logic.ts';
import { invoke } from './native.ts';
import {
  anchor, evidence, locate, matches, type Anchor, type DiffLine, type InspectionCard, type Range, type Snapshot,
} from './home-inspection-logic.ts';


const ranges: Record<Range,string> = { round: '本轮提交', workspace: '未提交', handback: '基线到交回提交' };
const status: Record<string,string> = { M:'修改', D:'删除', A:'新增', T:'类型变化', '??':'未跟踪' };
const short = (sha: string) => sha.slice(0, 12);
const position = (line: Pick<DiffLine,'before'|'after'>) =>
  (line.after != null ? '新 ' + line.after : '原 ' + line.before) + ' 行';

export function setupInspection(after: HTMLElement) {
  const root = node('details', 'home-inspection');
  const bar = node('div', 'home-drawer-acts');
  const picker = node('select', 'home-input home-select');
  picker.setAttribute('aria-label', '差异范围');
  for (const [value, label] of Object.entries(ranges)) {
    const option = node('option', '', label);
    option.value = value;
    picker.append(option);
  }
  const info = node('p', 'home-form-note');
  info.setAttribute('role', 'status');
  const files = node('select', 'home-input');
  files.setAttribute('aria-label', '查看文件差异');
  const body = node('div', 'home-form-part');
  const editor = node('div', 'home-form-part');
  const history = node('div', 'home-form-part');
  const notes = new Map<string, { spot: Anchor; text: string }>();
  let active: InspectionCard | null = null;
  let key = '';
  let snapshot: Snapshot | null = null;
  let ticket = 0;
  root.hidden = true;
  bar.append(picker, knob('刷新差异', 'home-button small', () => void load()));
  root.append(node('summary', '', '核对差异与验收证据'), bar, info, files, body, editor, history);
  after.after(root);

  function reset() {
    ticket++;
    snapshot = null;
    info.textContent = '';
    files.replaceChildren();
    files.hidden = true;
    body.replaceChildren();
    editor.replaceChildren();
    history.replaceChildren();
  }

  function displayNotes(card: InspectionCard, data: Snapshot) {
    history.replaceChildren();
    for (const { spot, text } of notes.values()) {
      const state = locate(spot, card, data);
      if (state === 'hidden') continue;
      if (!history.childElementCount) history.append(node('h3', '', '本机批注 · 仅在本次使用期间保留'));
      const label = ranges[spot.range] + ' · ' + short(spot.base) + ' → ' + short(spot.head) + ' · ' + spot.path + ' · ' + position(spot);
      const item = node('article', 'home-form-note');
      item.append(node('span', '', label), node('p', '', text));
      if (state === 'previous') item.append(node('strong', '', '原版本位置，待重新定位'));
      if (state === 'here') item.append(knob('定位原行', 'home-link', () => focusLine(spot)));
      history.append(item);
    }
  }

  function focusLine(spot: Pick<DiffLine,'before'|'after'>) {
    const hit = [...body.querySelectorAll<HTMLButtonElement>('.home-diff-row')].find(item =>
      item.dataset.before === String(spot.before) && item.dataset.after === String(spot.after));
    hit?.scrollIntoView({ block: 'nearest' });
    hit?.focus();
  }

  function annotate(card: InspectionCard, data: Snapshot, line: DiffLine) {
    const spot = anchor(card, data, line);
    if (!spot || data !== snapshot) return;
    const id = JSON.stringify(spot);
    const input = node('textarea', 'home-input');
    const label = node('label', 'home-field', '批注 · ' + short(spot.head) + ' · ' + position(line));
    input.maxLength = 600;
    input.value = notes.get(id)?.text ?? '';
    input.placeholder = '仅在本机保留，不发送到舰艇。清空文字即撤下批注。';
    input.oninput = () => {
      if (data !== snapshot) return;
      if (input.value.trim()) notes.set(id, { spot, text: input.value });
      else notes.delete(id);
      displayNotes(card, data);
    };
    label.append(input);
    editor.replaceChildren(label);
    input.focus();
  }

  function displayLines(card: InspectionCard, data: Snapshot) {
    const detail = data.detail;
    if (!detail) return;
    if (!detail.lines?.length) {
      body.append(node('p', 'home-form-note', detail.reason || '仅显示授权摘要。'));
      return;
    }
    const list = node('div', 'home-diff-list');
    list.setAttribute('aria-label', '原行号、新行号和差异');
    list.setAttribute('role', 'group');
    const page = document.createDocumentFragment();
    for (const line of detail.lines) {
      const row = data.head ? knob('', 'home-diff-row', () => annotate(card, data, line)) : node('div', 'home-diff-row');
      row.dataset.before = String(line.before);
      row.dataset.after = String(line.after);
      const sign = line.before == null ? '+' : line.after == null ? '−' : ' ';
      row.dataset.sign = sign;
      if (data.head) row.setAttribute('aria-label', '批注' + position(line) + ' ' + line.text);
      row.append(node('span', '', String(line.before ?? '')), node('span', '', String(line.after ?? '')),
        node('code', '', sign + ' ' + line.text));
      page.append(row);
    }
    list.append(page);
    body.append(node('p', 'home-form-note', data.head ? '原行号 / 新行号 · 点行写本机批注。' : '工作区会变化，未提交的行不挂批注。'), list);
  }

  async function load(index?: number) {
    if (!root.open || !active) return;
    const card = active;
    const range = picker.value as Range;
    const file = snapshot && index != null && index >= 0 ? { index, version: snapshot.version } : null;
    if (!file) reset();
    const id = ++ticket;
    info.textContent = file ? '正在读取选中文件…' : '正在核对提交范围…';
    body.replaceChildren();
    editor.replaceChildren();
    history.replaceChildren();
    try {
      const data = await invoke<Snapshot>('card_inspect', { ...runArgs(card), query: { range, file } });
      if (id !== ticket) return;
      if (!matches(card, data, range, file ?? undefined)) throw Error('版本已变化');
      snapshot = data;
      const description = short(data.base) + ' → ' + (data.head ? short(data.head) : '当前工作区');
      const count = data.files.length + (data.partial ? ' 个可见文件，清单不完整' : ' 个文件');
      info.textContent = description + ' · ' + count + '\n' + evidence(card, data);
      if (!file) {
        files.replaceChildren(node('option', '', '按文件查看差异'));
        for (const item of data.files) {
          files.append(node('option', '', (status[item.status] ?? '变更') + ' · ' + item.path));
        }
        files.hidden = !data.files.length;
      }
      displayLines(card, data);
      displayNotes(card, data);
    } catch {
      if (id !== ticket) return;
      reset();
      info.textContent = range === 'round' ? '无法确认本轮起点或当前授权，请刷新或查看其他范围。'
        : '版本或读取权限待核对，请刷新。没有本机验收提交时可查看工作区。';
    }
  }

  picker.onchange = () => { void load(); };
  files.onchange = () => { void load(files.selectedIndex - 1); };
  root.ontoggle = () => {
    if (!root.open) return reset();
    void load().then(() => {
      if (root.open && document.activeElement === root.querySelector('summary')) root.scrollIntoView({block:'start'});
    });
  };
  function close() {
    active = null;
    key = '';
    root.open = false;
    root.hidden = true;
    reset();
  }
  function clear() { close(); notes.clear(); }
  function show(card: InspectionCard, readOnly: boolean) {
    if (readOnly || !card.scope || !card.run_id) return close();
    const next = JSON.stringify([runKey(card), card.round, card.base_sha, card.device, card.phase,
      card.receipt, card.checked?.commit, card.checked?.at, card.checked?.output_sha256, card.criteria,
      card.checked?.passed, card.checked?.exit_code, card.review?.base_sha, card.review?.head_sha]);
    if (next === key) return;
    if (active && runKey(active) !== runKey(card)) close();
    key = next;
    active = card;
    root.hidden = false;
    reset();
    if (!root.open) picker.value = card.checked || card.kind === 'review' ? 'handback' : card.round ? 'round' : 'workspace';
    else void load();
  }
  return { show, close, clear, expand() {
    if (!active || root.hidden) return;
    root.open = true;
    root.querySelector('summary')?.focus();
    root.scrollIntoView({ block:'start' });
  } };
}
