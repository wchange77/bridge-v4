import { knob, node } from './home-dom.ts';
import { runArgs, runKey } from './home-logic.ts';
import { hash, identity, sha256, type InspectionCard, type Snapshot } from './home-inspection-logic.ts';
import { invoke } from './native.ts';

const kinds = { installer: '安装包', report: '测试报告', screenshot: '截图' };
interface Item {
  kind: keyof typeof kinds;
  visibility: 'details' | 'presence';
  status: 'missing' | 'pending' | 'present' | 'mismatch' | 'older';
  name?: string; device?: string; sha256?: string; bytes?: number; source_commit?: string;
}
interface Result {
  index: number;
  status: 'matched' | 'mismatch' | 'older' | 'large' | 'failed' | 'unavailable';
  recorded?: string; source_commit?: string; actual?: string; png_hex?: string;
  report?: { tests: number; failed: number; skipped: number; exit_code: number };
}
export interface ArtifactView extends Pick<Snapshot,'project' | 'work_id' | 'run_id' | 'scope' | 'device' | 'round' | 'version' | 'check'> {
  head: string; current: boolean; source: 'manifest' | 'release' | 'none' | 'invalid' | 'unavailable';
  items: Item[]; detail: Result | null;
}

export function validArtifacts(card: InspectionCard, data: ArtifactView, file?: { index: number; version: string }) {
  if (!identity(card, data) || !hash(data.head) || data.head !== card.checked?.commit ||
      !sha256(data.version) || !Array.isArray(data.items) || data.items.length > 16) return false;
  if (!data.items.every(item => Object.hasOwn(kinds,item.kind) && (item.visibility === 'presence' ||
    (item.visibility === 'details' && item.name && /^[A-Za-z0-9][A-Za-z0-9_. -]{0,119}$/.test(item.name) &&
     item.sha256 && sha256(item.sha256) && item.device && /^[A-Za-z0-9_-]{1,80}$/.test(item.device))))) return false;
  return file ? data.version === file.version && data.detail?.index === file.index &&
    data.items[file.index]?.visibility === 'details' : data.detail == null;
}

export function verification(data: ArtifactView) {
  const result = data.detail;
  const row = result && data.items[result.index];
  if (!result || !row || row.visibility !== 'details') return 'unavailable';
  if (result.status !== 'matched') return result.status;
  if (!row.sha256 || !sha256(row.sha256) || row.sha256 !== result.actual || row.status === 'mismatch') return 'mismatch';
  if (!data.current || result.recorded !== data.head || result.source_commit !== data.head ||
      (row.source_commit && row.source_commit !== data.head)) return 'older';
  if (row.status !== 'pending') return 'unavailable';
  if (row.kind === 'report') {
    const report = result.report;
    if (!report || !Number.isSafeInteger(report.tests) || !Number.isSafeInteger(report.skipped) ||
        report.skipped < 0 || report.tests <= report.skipped || report.failed !== 0 || report.exit_code !== 0) return 'failed';
  }
  if (row.kind === 'screenshot' && (!result.png_hex || !/^89504e470d0a1a0a[a-f0-9]+$/.test(result.png_hex) ||
      result.png_hex.length % 2 || result.png_hex.length > 4 * 1024 * 1024)) return 'unavailable';
  return 'matched';
}

function pngData(hex: string) {
  let binary = '';
  for (let i = 0; i < hex.length; i += 2) binary += String.fromCharCode(Number.parseInt(hex.slice(i,i+2), 16));
  return 'data:image/png;base64,' + btoa(binary);
}

function resultPanel(data: ArtifactView) {
  const result = data.detail!;
  const item = data.items[result.index];
  const state = verification(data);
  const reason = {
    matched: '文件摘要与本次验收提交一致。',
    mismatch: '大小或摘要不符，不能作为本次有效产物。',
    older: '来源提交或当前工作树不一致，保留为历史材料。',
    large: '超出核对上限，仅显示登记信息。',
    failed: '存在失败项、未运行测试或退出码异常。',
    unavailable: '无法核对内容，保留已授权的摘要。',
  }[state];
  const section = node('div', 'home-form-part');
  section.append(node('strong', '', reason || '未核实'));
  if (result.recorded && hash(result.recorded)) section.append(node('p', '', '文件提交 ' + result.recorded.slice(0, 12)));
  if (result.actual && sha256(result.actual)) section.append(node('p', '', '实际 SHA-256 ' + result.actual));
  const report = result.report;
  if (report && item.kind === 'report' && (state === 'matched' || state === 'failed')) {
    section.append(node('p', '', '测试 ' + report.tests + ' 项 · 失败 ' + report.failed + ' · 跳过 ' + report.skipped +
      ' · 退出码 ' + report.exit_code));
  }
  if (state === 'matched' && item.kind === 'screenshot' && result.png_hex) {
    const image = node('img');
    image.alt = '验收截图 ' + item.name;
    image.style.maxWidth = '100%';
    image.onerror = () => section.replaceChildren(node('p', '', '截图无法解码，仅显示登记信息。'));
    image.src = pngData(result.png_hex);
    section.append(image);
  }
  return section;
}

export function setupArtifacts(after: HTMLElement) {
  const panel = node('details', 'home-inspection');
  panel.hidden = true;
  const info = node('p', 'home-form-note');
  info.setAttribute('role','status');
  const list = node('div', 'home-form-part');
  panel.append(node('summary', '', '交付物与复测材料'), info, list);
  after.after(panel);
  let ticket = 0;
  let active: InspectionCard | null = null;
  let key = '';
  function reset() {
    ticket++;
    info.textContent = '';
    list.replaceChildren();
  }

  function render(card: InspectionCard, data: ArtifactView) {
    const source = { none:'没有登记其他交付物。', invalid:'清单格式或登记信息不符。',
      unavailable:'交付物清单无法读取。', manifest:'任务清单', release:'发布清单' }[data.source];
    info.textContent = [data.device || '设备待核实', data.head.slice(0,12), source].join(' · ') +
      (data.current ? '' : ' · 工作树不在本次提交或未核实');
    const check = data.check;
    if (check?.commit === data.head && check.output_sha256 === card.checked?.output_sha256 &&
        sha256(check.output_sha256) && check.exit_code === card.checked.exit_code && check.at === card.checked.at &&
        JSON.stringify(check.command) === JSON.stringify(card.criteria)) {
      info.textContent += '\n本机复测 · ' + check.command.join(' ') + ' · 退出码 ' + (check.exit_code ?? '未知') +
        '\n输出 SHA-256 ' + check.output_sha256;
    } else info.textContent += '\n本机复测依据待核对。';
    list.replaceChildren(knob('刷新材料', 'home-link', () => void load()));
    data.items.forEach((item,index) => {
      const row = node('article', 'home-form-note');
      list.append(row);
      if (item.visibility === 'presence') {
        row.append(node('p', '', kinds[item.kind] + (item.status === 'present' ? ' · 已登记且存在' : ' · 缺失') + ' · 仅可查看存在状态'));
        return;
      }
      const status = { missing:'文件缺失', pending:'未核对', present:'已登记', mismatch:'大小不符', older:'其他提交' }[item.status];
      row.append(node('h3', '', kinds[item.kind] + ' · ' + item.name), node('p', '',
        (data.source === 'release' ? '构建平台 ' : '来源设备 ') + item.device + ' · ' + status +
        (Number.isSafeInteger(item.bytes) ? ' · ' + item.bytes + ' 字节' : '')));
      if (item.source_commit && hash(item.source_commit)) row.append(node('p', '', '生成提交 ' + item.source_commit.slice(0,12)));
      row.append(node('p', '', '登记 SHA-256 ' + item.sha256));
      if (item.status !== 'missing') {
        const open = knob(item.kind === 'installer' ? '核对安装包，不执行' : '核对并查看', 'home-button small',
          () => void load({ index, version:data.version }));
        open.setAttribute('aria-label', open.textContent + ' · ' + item.name);
        row.append(open);
      }
      if (data.detail?.index === index) row.append(resultPanel(data));
    });
  }

  async function load(file?: { index: number; version: string }) {
    if (!panel.open || !active) return;
    reset();
    const id = ticket;
    const card = active;
    info.textContent = file ? '正在核对文件来源和摘要…' : '正在读取本卡验收记录和交付物清单…';
    try {
      const result = await invoke<ArtifactView>('card_artifacts', { ...runArgs(card), query:{ file: file ?? null } });
      if (id !== ticket) return;
      if (!validArtifacts(card, result, file)) throw Error('材料已变化');
      render(card,result);
    } catch {
      if (id !== ticket) return;
      reset();
      info.textContent = '版本或授权待核对，暂时无法查看材料。';
      list.append(knob('重新核对', 'home-link', () => void load()));
    }
  }
  panel.ontoggle = () => { if (panel.open) void load(); else reset(); };
  function close() {
    active = null;
    key = '';
    panel.open = false;
    panel.hidden = true;
    reset();
  }
  function show(card: InspectionCard, readOnly: boolean) {
    if (readOnly || !card.scope || !card.run_id || !card.checked || card.kind === 'review') return close();
    const next = JSON.stringify([runKey(card),card.round,card.device,card.base_sha,card.checked.commit,card.checked.at,
      card.checked.output_sha256,card.checked.exit_code,card.criteria,card.phase]);
    if (next === key) return;
    if (active && runKey(active) !== runKey(card)) close();
    active = card;
    key = next;
    panel.hidden = false;
    reset();
    if (panel.open) void load();
  }
  return { show, close, clear: close };
}
