import { createChatDrafts, mountPodChat, safePublicUrl } from './pod_chat.js';
import { mountPodWeekly } from './pod_weekly.js';
import { mountPodPlugins } from './pod_plugins.js';

export const id = 'pod';
const api = '/api/vessel/pod';
const prefix = '#pod?';
const labels = ['概览与周报', '分支与 PoW', '文件与清理', '项目群聊', '智力中枢', '组件与插件'];
const tabNames = ['overview', 'branches', 'files', 'chat', 'intel', 'plugins'];
const podHash = (project, index) => prefix + new URLSearchParams({ project, tab: tabNames[index] });
function tabFromHash(hash) {
  const tabs = hash.startsWith(prefix) ? new URLSearchParams(hash.slice(prefix.length)).getAll('tab') : [];
  return tabs.length === 1 ? Math.max(0, tabNames.indexOf(tabs[0])) : 0;
}
const levels = { ro: '只读', handback: '可交回', merge: '可合并', owner: '所有者' };
const number = new Intl.NumberFormat('zh-CN');
const items = (value) => Array.isArray(value) ? value : [];
const levelLabel = (access) => Object.hasOwn(levels,access) ? levels[access] : '权限待确认';
const shortRef = (ref) => ref?.replace(/^refs\/heads\//, '') || '—';
const validId = (value) => typeof value === 'string' && /^[a-z0-9][a-z0-9._-]{0,79}$/i.test(value) && !value.includes('..');
const validWorkId = (value) => typeof value === 'string' && /^wk-\d{8}-\d{4}-[0-9a-f]{4}$/.test(value.trim());
const validRecallId = (value) => typeof value === 'string' && /^rc-[0-9a-f]{16}$/.test(value.trim());
const query = (path, params) => `${path}?${new URLSearchParams(params)}`;
const OP_LABELS = { strike: '划掉', comment: '批注', insert: '新增' };
const HANDOVER_STATUS = { draft: '草稿', in_review: '审批中', finalized: '已定稿' };
const DECISION_LABELS = { pending: '待定', accepted: '已接受', rejected: '已驳回' };
const SURFACE_LABELS = { mcp: 'MCP', git_gate: 'Git 门卫', clean: '本机清理', handover: '交接审批', help: '帮忙金卡', pod: '项目舱' };
const VERDICT_META = {
  allow: { label: '放行 allow', tone: 'ok' },
  confirm: { label: '待确认 confirm', tone: 'warn' },
  block: { label: '阻断 block', tone: 'danger' },
};
let mountCount = 0;

const podIncStyles = `
.vessel-pod .pod-subhead { display:flex; flex-wrap:wrap; align-items:center; justify-content:space-between; gap:.5rem .75rem; min-width:0; }
.vessel-pod .pod-form-grid { display:grid; gap:.6rem; grid-template-columns:repeat(auto-fit, minmax(min(100%, 9.5rem), 1fr)); min-width:0; }
.vessel-pod .pod-form-stack { display:grid; gap:.6rem; padding:.85rem; border:1px solid var(--vs-line); border-radius:.6rem; background:var(--vs-ground); min-width:0; }
.vessel-pod .pod-form-stack label { display:grid; gap:.3rem; min-width:0; color:var(--vs-muted); font-size:.84rem; }
.vessel-pod .pod-form-stack textarea { width:100%; min-height:4.5rem; padding:.5rem .7rem; border:1px solid var(--vs-line-strong); border-radius:.5rem; background:var(--vs-well); color:var(--vs-text); font:inherit; resize:vertical; }
.vessel-pod .pod-lines { list-style:none; padding:.4rem 0; margin:0; max-height:15rem; overflow:auto; border:1px solid var(--vs-line); border-radius:.55rem; background:var(--vs-well); font-family:var(--vs-mono); font-size:.8rem; line-height:1.6; }
.vessel-pod .pod-line { display:grid; grid-template-columns:2.5rem minmax(0, 1fr); gap:.5rem; padding:.15rem .6rem .15rem .35rem; background:var(--vs-well); }
.vessel-pod .pod-line[data-mark='strike'] { background:var(--vs-coral-bg); }
.vessel-pod .pod-line[data-mark='strike'] .pod-linetext { color:var(--vs-coral); text-decoration:line-through; }
.vessel-pod .pod-line[data-mark='comment'] { background:var(--vs-comment-bg); }
.vessel-pod .pod-lineno { min-height:0; padding:0 .25rem; border:0; background:transparent; box-shadow:none; color:var(--vs-muted); text-align:right; font-family:var(--vs-mono); font-weight:600; font-size:.78rem; line-height:1.6; }
.vessel-pod .pod-lineno:hover:not(:disabled) { background:transparent; color:var(--vs-violet); }
.vessel-pod .pod-linetext { color:var(--vs-text); white-space:pre-wrap; overflow-wrap:anywhere; }
.vessel-pod .pod-ann-item, .vessel-pod .pod-call-item { display:grid; gap:.4rem; width:100%; padding:.7rem .85rem; border:1px solid var(--vs-line); border-radius:.55rem; background:var(--vs-ground); min-width:0; }
.vessel-pod .pod-badges { display:flex; flex-wrap:wrap; align-items:center; gap:.35rem .5rem; }
.vessel-pod .pod-badge { display:inline-flex; align-items:center; padding:.12rem .55rem; border:1px solid var(--vs-line-strong); border-radius:999px; background:var(--vs-raised); color:var(--vs-light); font-family:var(--vs-font-sans); font-weight:550; font-size:.75rem; line-height:1.35; font-variant-numeric:tabular-nums; white-space:nowrap; }
.vessel-pod .pod-badge[data-tone='ok'] { background:var(--vs-green-bg); border-color:var(--vs-green-edge); color:var(--vs-green); }
.vessel-pod .pod-badge[data-tone='warn'] { background:var(--vs-gold-bg); border-color:var(--vs-gold-edge); color:var(--vs-gold); }
.vessel-pod .pod-badge[data-tone='danger'] { background:var(--vs-coral-bg); border-color:var(--vs-coral-edge); color:var(--vs-coral); }
.vessel-pod .pod-badge[data-tone='info'] { background:var(--vs-violet-deep); border-color:var(--vs-violet-edge); color:var(--vs-violet); }
.vessel-pod .pod-pre { margin:0; padding:.65rem .8rem; max-height:15rem; overflow:auto; white-space:pre-wrap; overflow-wrap:anywhere; border:1px solid var(--vs-line); border-radius:.55rem; background:var(--vs-well); color:var(--vs-light); font-family:var(--vs-mono); font-size:.8rem; line-height:1.6; }
.vessel-pod .pod-recall-box { display:grid; gap:.45rem; margin-top:.5rem; padding-top:.5rem; border-top:1px solid var(--vs-line); min-width:0; }
.vessel-pod .pod-guard-warn { padding:.6rem .75rem; border:1px solid var(--vs-gold-edge-strong); border-radius:.5rem; background:var(--vs-gold-bg); color:var(--vs-gold); font-size:.84rem; }
.vessel-pod .pod-inline-check { display:inline-flex; align-items:center; gap:.45rem; color:var(--vs-light); font-size:.84rem; cursor:pointer; }
.vessel-pod .pod-chip-list { display:flex; flex-wrap:wrap; gap:.4rem; }
.vessel-pod .pod-chip { display:inline-flex; align-items:center; gap:.4rem; padding:.2rem .55rem; border:1px solid var(--vs-line-strong); border-radius:.45rem; background:var(--vs-raised); color:var(--vs-light); font-size:.8rem; }
.vessel-pod .pod-chip button { min-height:0; padding:.05rem .35rem; font-size:.76rem; }
.vessel-pod .pod-check-group { display:flex; flex-wrap:wrap; gap:.5rem .9rem; }
.vessel-pod .vs-card dialog label { display:grid; gap:.3rem; min-width:0; color:var(--vs-muted); font-size:.84rem; }
.vessel-pod .vs-card dialog label.pod-inline-check { display:flex; align-items:center; color:var(--vs-light); }
@media (max-width: 720px) {
  .vessel-pod .vs-tabs { grid-template-columns:repeat(3, minmax(0, 1fr)); }
}
`;

export function projectFromHash(hash) {
  if (!hash.startsWith(prefix)) return '';
  const values = new URLSearchParams(hash.slice(prefix.length)).getAll('project');
  return values.length === 1 ? values[0] : '';
}

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(label, click, className) {
  const node = el('button', label, className);
  node.type = 'button';
  node.addEventListener('click', click);
  return node;
}

function block(title, ...children) {
  const section = el('section', null, 'vs-card');
  section.append(el('h2', title), ...children);
  return section;
}

function list(values, empty, row) {
  if (!values.length) return el('p', empty, 'vs-muted vs-empty');
  const list = el('ul', null, 'vs-list');
  for (const value of values) {
    const item = el('li');
    item.append(...row(value));
    list.append(item);
  }
  return list;
}

function status(message, loading = false) {
  const node = el('p', message, 'vs-muted');
  node.setAttribute('role', 'status');
  busy(node, loading);
  return node;
}

function readFailure(cause, source) {
  if (!navigator.onLine) return '网络已断开，暂时无法加载，请重试。';
  if (cause?.status === 401 || cause?.status === 403) return failed(cause);
  return cause instanceof TypeError
    ? `未能连接舰艇以读取${source}，暂时无法加载，请重试。`
    : `舰艇未能提供${source}，暂时无法加载，请重试。`;
}

function podState(message, { loading = false, retry } = {}) {
  const box = el('div', null, 'vs-state');
  box.append(status(message, loading));
  if (retry) box.append(button('重试', retry));
  return box;
}

// 加载文字同时给读屏和视图；不以动效或颜色代替状态。
function busy(node, on) {
  node.setAttribute('aria-busy', String(on));
}

function bytes(size) {
  if (!Number.isFinite(size)) return '—';
  if (size < 1024) return `${number.format(size)} B`;
  const unit = Math.min(3, Math.floor(Math.log(size) / Math.log(1024)));
  return `${(size / (1024 ** unit)).toFixed(unit === 1 ? 0 : 1)} ${['B', 'KiB', 'MiB', 'GiB'][unit]}`;
}

function failed(cause) {
  if (cause?.status === 401) return '登录状态已过期，请重新登录。';
  if (cause?.status === 403) return '没有这项操作的授权。';
  if (cause?.status === 409) return cause?.data?.detail ? `需要二次确认：${cause.data.detail}` : '状态已变化，请刷新后重试。';
  return '暂时无法加载，请重试。';
}

export async function requestJSON(path, { method = 'GET', body, signal, headers } = {}) {
  const outgoing = new Headers(headers);
  if (body !== undefined) {
    outgoing.set('Content-Type', 'application/json');
    outgoing.set('X-Bridge', '1');
  }
  const response = await fetch(path, { method, signal, headers: outgoing, body: body === undefined ? undefined : JSON.stringify(body),
    credentials: 'same-origin', redirect: 'error', cache: 'no-store' });
  if (!response.ok) {
    let data = null;
    try { data = await response.json(); } catch {}
    throw Object.assign(new Error(`HTTP ${response.status}`), { status: response.status, data });
  }
  return response.json();
}

function makeWorkId() {
  const stamp = new Date().toISOString().slice(0, 16).replace(/[-:]/g, '').replace('T', '-');
  const random = crypto.getRandomValues(new Uint16Array(1))[0].toString(16).padStart(4, '0');
  return `wk-${stamp}-${random}`;
}

function badge(text, tone = '') {
  const node = el('span', text, 'pod-badge');
  if (tone) node.dataset.tone = tone;
  return node;
}

function formatTs(ts) {
  if (!Number.isFinite(ts) || ts <= 0) return '—';
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) return '—';
  const pad = (n) => String(n).padStart(2, '0');
  return `${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function recallExpander(ctx, recallId, project = ctx.project, hintBytes = 0) {
  const box = el('div', null, 'pod-recall-box');
  const bar = el('div', null, 'vs-toolbar');
  const tag = el('code', hintBytes ? `${recallId} · ${number.format(hintBytes)} B` : recallId);
  const meta = el('p', '', 'vs-muted');
  meta.hidden = true;
  const pre = el('pre', '', 'pod-pre');
  pre.hidden = true;
  let loaded = false, open = false, busyFlag = false, full = '', nextOffset = 0;

  async function loadSlice(offset) {
    if (busyFlag) return;
    busyFlag = true;
    toggle.disabled = true;
    more.disabled = true;
    meta.hidden = false;
    meta.textContent = '正在按需召回全文…';
    busy(meta, true);
    try {
      const path = `/v1/projects/${encodeURIComponent(project)}/recall/${encodeURIComponent(recallId)}?offset=${offset}&limit=16384`;
      const slice = await ctx.request(path);
      if (ctx.signal.aborted) return;
      full += slice.content || '';
      const returned = Number.isFinite(slice.returned_bytes) ? slice.returned_bytes : new TextEncoder().encode(slice.content || '').length;
      const total = Number.isFinite(slice.byte_len) ? slice.byte_len : offset + returned;
      const hasMore = slice.truncated === true && Number.isFinite(slice.next_offset);
      nextOffset = hasMore ? slice.next_offset : null;
      loaded = true;
      open = true;
      pre.textContent = full;
      pre.hidden = false;
      toggle.textContent = '收起全文';
      more.hidden = !hasMore;
      meta.textContent = `已召回 ${number.format((slice.offset || 0) + returned)} / ${number.format(total)} B${hasMore ? ' · 可继续加载' : ' · 已读完'} · SHA-256 ${(slice.sha256 || '').slice(0, 12)}`;
    } catch (cause) {
      if (!ctx.signal.aborted) meta.textContent = failed(cause);
    } finally {
      busyFlag = false;
      busy(meta, false);
      toggle.disabled = false;
      more.disabled = false;
    }
  }

  const toggle = button('按需召回全文', () => {
    if (!loaded) { void loadSlice(0); return; }
    open = !open;
    pre.hidden = !open;
    meta.hidden = !open;
    more.hidden = !open || nextOffset === null;
    toggle.textContent = open ? '收起全文' : '展开全文';
  });
  const more = button('加载下一段', () => {
    if (nextOffset !== null) void loadSlice(nextOffset);
  });
  more.hidden = true;
  bar.append(tag, toggle, more);
  box.append(bar, meta, pre);
  return box;
}

function createGuardConfirmDialog(ctx) {
  const dialog = el('dialog');
  dialog.setAttribute('aria-label', '多步越界风险确认');
  const form = el('form');
  form.method = 'dialog';
  const title = el('h3', '多步越界风险确认');
  const detail = el('p', '');
  const flags = el('ul', null, 'vs-list');
  const cancel = el('button', '取消');
  cancel.value = 'cancel';
  cancel.formNoValidate = true;
  cancel.autofocus = true;
  const proceed = el('button', '确认继续提交', 'vs-gold');
  proceed.value = 'confirm';
  form.append(title, detail, flags, cancel, proceed);
  dialog.append(form);
  ctx.signal.addEventListener('abort', () => { if (dialog.open) dialog.close(); }, { once: true });

  function ask(payload) {
    if (dialog.open) return Promise.resolve(false);
    detail.textContent = payload?.detail || '门卫检测到多步组合风险，需要人工二次确认。';
    flags.replaceChildren(...items(payload?.risk_flags).map((flag) => el('li', `风险标记：${flag}`)));
    dialog.returnValue = '';
    return new Promise((resolve) => {
      dialog.addEventListener('close', () => resolve(dialog.returnValue === 'confirm'), { once: true });
      dialog.showModal();
    });
  }

  async function requestWithConfirm(path, { method = 'POST', body, headers } = {}) {
    try {
      return await ctx.request(path, { method, body, headers });
    } catch (cause) {
      if (cause?.status === 409 && cause?.data?.needs_confirm === true) {
        const accepted = await ask(cause.data);
        if (!accepted) {
          const cancelled = new Error('已取消多步确认提交');
          cancelled.cancelled = true;
          throw cancelled;
        }
        const confirmHeaders = new Headers(headers);
        confirmHeaders.set('X-Bridge-Confirm', '1');
        return ctx.request(path, { method, body, headers: confirmHeaders });
      }
      throw cause;
    }
  }

  function postWithConfirm(path, body) {
    return requestWithConfirm(path, { method: 'POST', body });
  }

  return { dialog, requestWithConfirm, postWithConfirm };
}

function handoverPanel(ctx, canWrite) {
  const base = `/v1/projects/${encodeURIComponent(ctx.project)}/handovers`;
  const guard = createGuardConfirmDialog(ctx);
  const picker = el('select');
  picker.setAttribute('aria-label', '选择交接单');
  const feedback = status(ctx.readOnly ? '只读模式按需加载交接单。' : '正在读取交接单。', !ctx.readOnly);
  const viewer = el('div', null, 'vs-grid');
  let currentDoc = null;

  const createWrap = el('details');
  const createSummary = el('summary', '新建交接单');
  const createForm = el('form', null, 'pod-form-stack');
  const newWorkId = el('input');
  newWorkId.name = 'work_id';
  newWorkId.placeholder = '留空自动生成 wk-…';
  newWorkId.maxLength = 40;
  const newTitle = el('input');
  newTitle.name = 'title';
  newTitle.required = true;
  newTitle.maxLength = 200;
  newTitle.placeholder = '交接单标题';
  const newSource = el('textarea');
  newSource.name = 'source_markdown';
  newSource.required = true;
  newSource.placeholder = '逐行填写交接单正文 Markdown';
  const newRecalls = el('input');
  newRecalls.name = 'recall_ids';
  newRecalls.placeholder = '关联召回 ID（逗号分隔，选填）';
  const createSubmit = el('button', '创建交接单', 'vs-gold');
  const mkLabel = (text, control) => { const lbl = el('label', text); lbl.append(control); return lbl; };
  createForm.append(
    mkLabel('工作编号（选填）', newWorkId),
    mkLabel('交接单标题', newTitle),
    mkLabel('交接正文 Markdown', newSource),
    mkLabel('关联 recall_id（选填）', newRecalls),
    createSubmit,
  );
  createWrap.append(createSummary, createForm);
  createWrap.hidden = !canWrite;

  const toolbar = el('div', null, 'vs-toolbar');
  const refreshBtn = button(ctx.readOnly ? '读取交接单' : '刷新交接单', () => { void loadList(currentDoc?.work_id); });
  toolbar.append(picker, refreshBtn);

  function renderDoc(doc) {
    currentDoc = doc;
    viewer.replaceChildren();
    if (!doc) return;
    const head = el('div', null, 'pod-subhead');
    const titleWrap = el('div');
    titleWrap.append(el('h3', doc.title), el('p', `${doc.work_id} · 作者 ${doc.author}`, 'vs-muted'));
    const tone = doc.status === 'finalized' ? 'ok' : doc.status === 'in_review' ? 'warn' : '';
    head.append(titleWrap, badge(HANDOVER_STATUS[doc.status] || doc.status, tone));
    viewer.append(head);

    if (items(doc.recall_ids).length) {
      const recallWrap = el('div');
      for (const recallId of doc.recall_ids) recallWrap.append(recallExpander(ctx, recallId));
      viewer.append(recallWrap);
    }

    const sourceLines = String(doc.source_markdown || '').split(/\r?\n/);
    const struck = new Set();
    const commented = new Set();
    for (const ann of items(doc.annotations)) {
      if (ann.decision === 'rejected') continue;
      if (ann.op === 'strike') for (let n = ann.line_start; n <= ann.line_end; n += 1) struck.add(n);
      if (ann.op === 'comment') for (let n = ann.line_start; n <= ann.line_end; n += 1) commented.add(n);
    }

    const opSelect = el('select');
    opSelect.setAttribute('aria-label', '三动作类型');
    for (const [val, label] of [['strike', '划掉 (strike)'], ['comment', '批注 (comment)'], ['insert', '新增 (insert)']]) {
      opSelect.append(new Option(label, val));
    }
    const lineStart = el('input');
    lineStart.type = 'number';
    lineStart.min = '1';
    lineStart.value = '1';
    lineStart.setAttribute('aria-label', '起始行');
    const lineEnd = el('input');
    lineEnd.type = 'number';
    lineEnd.min = '1';
    lineEnd.value = '1';
    lineEnd.setAttribute('aria-label', '结束行');
    const lineEndLabel = mkLabel('结束行', lineEnd);
    const annText = el('textarea');
    annText.maxLength = 4096;
    annText.placeholder = '填写批注或新增行内容';
    annText.setAttribute('aria-label', '审批动作文本');
    const annTextLabel = mkLabel('动作文本', annText);
    const syncOp = () => {
      const op = opSelect.value;
      annTextLabel.hidden = op === 'strike';
      annText.disabled = op === 'strike';
      if (op === 'strike') annText.value = '';
      lineEndLabel.hidden = op === 'insert';
      lineEnd.disabled = op === 'insert';
      lineStart.min = op === 'insert' ? '0' : '1';
      lineEnd.min = op === 'insert' ? '0' : '1';
      if (op === 'insert') lineEnd.value = lineStart.value || '0';
      else if (Number(lineStart.value) < 1) { lineStart.value = '1'; lineEnd.value = '1'; }
    };
    opSelect.onchange = syncOp;
    lineStart.oninput = () => { if (opSelect.value === 'insert') lineEnd.value = lineStart.value; };
    syncOp();

    const ol = el('ol', null, 'pod-lines');
    ol.setAttribute('aria-label', '交接单逐行正文');
    sourceLines.forEach((lineText, idx) => {
      const no = idx + 1;
      const li = el('li', null, 'pod-line');
      if (struck.has(no)) li.dataset.mark = 'strike';
      else if (commented.has(no)) li.dataset.mark = 'comment';
      const pick = button(String(no), () => {
        lineStart.value = String(no);
        lineEnd.value = String(no);
      }, 'pod-lineno');
      pick.title = `选择第 ${no} 行`;
      li.append(pick, el('span', lineText, 'pod-linetext'));
      ol.append(li);
    });
    viewer.append(ol);

    if (canWrite && doc.status !== 'finalized') {
      const annForm = el('form', null, 'pod-form-stack');
      const grid = el('div', null, 'pod-form-grid');
      grid.append(mkLabel('受限动作', opSelect), mkLabel('起始行', lineStart), lineEndLabel);
      const submitAnn = el('button', '提交审批动作');
      annForm.append(grid, annTextLabel, submitAnn);
      annForm.addEventListener('submit', async (event) => {
        event.preventDefault();
        const op = opSelect.value;
        const start = Number(lineStart.value);
        const end = op === 'insert' ? start : Number(lineEnd.value);
        const text = annText.value.trim();
        if (!Number.isInteger(start) || !Number.isInteger(end)) { feedback.textContent = '行号必须为整数。'; return; }
        if (op === 'strike' && (start < 1 || end < start || end > sourceLines.length || text)) {
          feedback.textContent = '划掉动作须选有效行号且不能附带文本。';
          return;
        }
        if (op === 'comment' && (start < 1 || end < start || end > sourceLines.length || !text)) {
          feedback.textContent = '批注动作须选有效行号并填写批注内容。';
          return;
        }
        if (op === 'insert' && (start < 0 || start > sourceLines.length || !text)) {
          feedback.textContent = '新增动作须指定 0..总行数 锚点并填写内容。';
          return;
        }
        submitAnn.disabled = true;
        try {
          const payload = op === 'strike' ? { op, line_start: start, line_end: end } : { op, line_start: start, line_end: end, text };
          const updated = await guard.postWithConfirm(`${base}/${encodeURIComponent(doc.work_id)}/annotate`, payload);
          feedback.textContent = `已提交「${OP_LABELS[op]}」动作。`;
          renderDoc(updated);
        } catch (cause) {
          feedback.textContent = cause?.cancelled ? '已取消提交。' : failed(cause);
        } finally { submitAnn.disabled = false; }
      });
      viewer.append(annForm);
    }

    const annNodes = items(doc.annotations).map((ann) => {
      const box = el('article', null, 'pod-ann-item');
      const meta = el('div', null, 'pod-badges');
      const opTone = ann.op === 'strike' ? 'danger' : ann.op === 'insert' ? 'ok' : 'info';
      const decTone = ann.decision === 'accepted' ? 'ok' : ann.decision === 'rejected' ? 'danger' : 'warn';
      const range = ann.op === 'insert'
        ? (ann.line_start === 0 ? '首行前插入' : `第 ${ann.line_start} 行后插入`)
        : ann.line_start === ann.line_end ? `L${ann.line_start}` : `L${ann.line_start}-L${ann.line_end}`;
      meta.append(
        badge(OP_LABELS[ann.op] || ann.op, opTone),
        el('code', range),
        el('span', ann.author, 'vs-muted'),
        badge(DECISION_LABELS[ann.decision] || ann.decision, decTone),
      );
      box.append(meta);
      if (ann.text) box.append(el('p', ann.text, 'vs-copy'));
      if (canWrite && doc.status !== 'finalized') {
        const actions = el('div', null, 'vs-toolbar');
        for (const [decision, label] of [['accepted', '接受'], ['rejected', '驳回']]) {
          const btn = button(label, async () => {
            btn.disabled = true;
            try {
              const updated = await guard.postWithConfirm(`${base}/${encodeURIComponent(doc.work_id)}/decide`, { decisions: [{ id: ann.id, decision }] });
              feedback.textContent = `已标记 ${ann.id} 为${DECISION_LABELS[decision]}。`;
              renderDoc(updated);
            } catch (cause) {
              feedback.textContent = cause?.cancelled ? '已取消操作。' : failed(cause);
            } finally { btn.disabled = false; }
          });
          btn.disabled = ann.decision === decision;
          actions.append(btn);
        }
        box.append(actions);
      }
      return box;
    });
    if (annNodes.length) {
      const annList = el('div', null, 'vs-grid');
      annList.append(...annNodes);
      viewer.append(annList);
    } else {
      viewer.append(el('p', '暂无三动作批注（仅支持划掉、批注或新增，不提供整篇覆写）。', 'vs-muted'));
    }

    if (canWrite && doc.status !== 'finalized') {
      const finalizeBtn = button('一键去标定稿', async () => {
        finalizeBtn.disabled = true;
        try {
          const updated = await guard.postWithConfirm(`${base}/${encodeURIComponent(doc.work_id)}/finalize`, {});
          feedback.textContent = '交接单已去标定稿。';
          renderDoc(updated);
          await loadList(updated.work_id, true);
        } catch (cause) {
          feedback.textContent = cause?.cancelled ? '已取消定稿。' : failed(cause);
        } finally { finalizeBtn.disabled = false; }
      }, 'vs-gold');
      viewer.append(finalizeBtn);
    }

    if (doc.status === 'finalized' && typeof doc.final_markdown === 'string') {
      const finalWrap = el('div', null, 'pod-form-stack');
      finalWrap.append(el('code', `定稿 SHA-256：${doc.final_sha256 || '—'}`), el('pre', doc.final_markdown, 'pod-pre'));
      viewer.append(finalWrap);
    }
  }

  async function loadDoc(workId) {
    if (!workId) { renderDoc(null); return; }
    busy(feedback, true);
    feedback.textContent = '正在读取交接单正文…';
    try {
      const doc = await ctx.request(`${base}/${encodeURIComponent(workId)}`);
      if (ctx.signal.aborted) return;
      renderDoc(doc);
      feedback.textContent = '';
    } catch (cause) {
      if (!ctx.signal.aborted) feedback.textContent = failed(cause);
    } finally { busy(feedback, false); }
  }

  async function loadList(preferWorkId, keepDoc = false) {
    busy(feedback, true);
    feedback.textContent = '正在加载交接单列表…';
    try {
      const data = await ctx.request(base);
      if (ctx.signal.aborted) return;
      const rows = items(data.handovers);
      picker.replaceChildren(...rows.map((row) => new Option(
        `${row.title} (${row.work_id} · ${HANDOVER_STATUS[row.status] || row.status})`,
        row.work_id,
      )));
      picker.disabled = rows.length === 0;
      if (!rows.length) {
        if (!keepDoc) renderDoc(null);
        feedback.textContent = '当前项目暂无交接单。';
        return;
      }
      const next = preferWorkId && rows.some((row) => row.work_id === preferWorkId) ? preferWorkId : rows[0].work_id;
      picker.value = next;
      if (!keepDoc) await loadDoc(next);
      else feedback.textContent = '';
    } catch (cause) {
      if (!ctx.signal.aborted) feedback.textContent = failed(cause);
    } finally { busy(feedback, false); }
  }

  picker.onchange = () => { void loadDoc(picker.value); };
  createForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    const rawId = newWorkId.value.trim();
    const workId = rawId || makeWorkId();
    if (!validWorkId(workId)) { feedback.textContent = '工作编号格式应为 wk-YYYYMMDD-HHMM-4位十六进制。'; return; }
    const recallIds = newRecalls.value.split(/[\s,，]+/).map((s) => s.trim()).filter(Boolean);
    if (recallIds.some((id) => !validRecallId(id))) { feedback.textContent = '关联 recall_id 格式应为 rc- 加 16 位十六进制。'; return; }
    createSubmit.disabled = true;
    try {
      const body = { work_id: workId, title: newTitle.value.trim(), source_markdown: newSource.value.trim() };
      if (recallIds.length) body.recall_ids = recallIds;
      const created = await guard.postWithConfirm(base, body);
      createForm.reset();
      createWrap.open = false;
      feedback.textContent = `已创建交接单 ${created.work_id}。`;
      await loadList(created.work_id);
    } catch (cause) {
      feedback.textContent = cause?.cancelled ? '已取消创建交接单。' : failed(cause);
    } finally { createSubmit.disabled = false; }
  });

  if (!ctx.readOnly) void loadList();
  return block('交接单 · 三动作审批', toolbar, createWrap, feedback, viewer, guard.dialog);
}

function callsTimelinePanel(ctx, data) {
  const workSelect = el('select');
  workSelect.setAttribute('aria-label', '按任务筛选 Calls');
  workSelect.append(new Option('全部任务', ''));
  for (const task of items(data.tasks)) {
    if (task.work_id) workSelect.append(new Option(task.work_id, task.work_id));
  }
  const workInput = el('input');
  workInput.placeholder = '输入 work_id（选填）';
  workInput.setAttribute('aria-label', '按 work_id 筛选审计');
  workInput.maxLength = 40;
  const feedback = status(ctx.readOnly ? '只读模式按需加载 Calls 审计时间线。' : '正在读取 Calls 审计时间线。', !ctx.readOnly);
  const rowsBox = el('div', null, 'vs-grid');

  async function loadCalls() {
    const selected = workInput.value.trim() || workSelect.value;
    if (selected && !validWorkId(selected)) {
      feedback.textContent = 'work_id 格式无效。';
      return;
    }
    busy(feedback, true);
    feedback.textContent = '正在读取 Calls 审计时间线…';
    try {
      const params = new URLSearchParams({ limit: '100' });
      if (selected) params.set('work_id', selected);
      const res = await ctx.request(`/v1/projects/${encodeURIComponent(ctx.project)}/audit/calls?${params}`);
      if (ctx.signal.aborted) return;
      const calls = items(res.calls);
      rowsBox.replaceChildren(...(calls.length ? calls.map((entry) => {
        const card = el('article', null, 'pod-call-item');
        const head = el('div', null, 'pod-badges');
        const verdict = VERDICT_META[entry.verdict] || { label: entry.verdict || 'unknown', tone: '' };
        head.append(
          el('code', formatTs(entry.ts)),
          badge(SURFACE_LABELS[entry.surface] || entry.surface, 'info'),
          badge(verdict.label, verdict.tone),
        );
        if (entry.work_id) head.append(el('code', entry.work_id));
        const summary = el('p', `${entry.actor || 'system'} · ${entry.action} → ${entry.target}`, 'vs-copy');
        card.append(head, summary);
        if (items(entry.risk_flags).length) {
          const flags = el('div', null, 'pod-badges');
          for (const flag of entry.risk_flags) flags.append(badge(flag, 'warn'));
          card.append(flags);
        }
        if (entry.detail) card.append(el('p', entry.detail, 'vs-muted'));
        return card;
      }) : [el('p', '暂无匹配的 Calls 审计记录。', 'vs-muted vs-empty')]));
      feedback.textContent = `共 ${calls.length} 条审计事件`;
    } catch (cause) {
      if (!ctx.signal.aborted) feedback.textContent = failed(cause);
    } finally { busy(feedback, false); }
  }

  const toolbar = el('div', null, 'vs-toolbar');
  const queryBtn = button(ctx.readOnly ? '读取时间线' : '刷新时间线', () => { void loadCalls(); });
  toolbar.append(workSelect, workInput, queryBtn);
  workSelect.onchange = () => { workInput.value = workSelect.value; void loadCalls(); };
  workInput.addEventListener('keydown', (event) => { if (event.key === 'Enter') { event.preventDefault(); void loadCalls(); } });
  if (!ctx.readOnly) void loadCalls();
  return block('Calls 审计时间线', toolbar, feedback, rowsBox);
}

export function load(project, { request = requestJSON, signal } = {}) {
  return request(project ? query(api, { project }) : api, { signal });
}

const ORIGIN_CREDENTIAL = /(?<![a-z0-9])(?:(?:bvl_|bm_|brf_|gh[pousr]_|github_pat_|glpat-|sk[-_])[a-z0-9_-]{12,}|(?:akia|asia)[a-z0-9]{16}(?![a-z0-9])|aiza[a-z0-9_-]{25,}|eyj[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{12,})|-----begin .*private key-----/i;
const ORIGIN_PRIVATE_REF = /private|\.env|\.ssh|\.gemini|\.claude|\.codex|oauth|credential|cookie|api_key|bearer(?:\s|$)|secret_key|access_token|refresh_token|client_secret|passwd|-----begin|(?<![a-z0-9])(?:bvl_|bm_|brf_|sk[-_]|gh[pousr]_|github_pat_|glpat-)|(?<![a-z0-9])(?:akia|asia)[a-z0-9]{16}(?![a-z0-9])|(?<![a-z0-9])aiza[a-z0-9_-]{25,}|(?<![a-z0-9])eyj[a-z0-9_-]{8,}\.[a-z0-9_-]{8,}\.[a-z0-9_-]{12,}/i;

function parseIpv4Host(host) {
  const m = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(host);
  if (!m) return null;
  const octets = [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])];
  return octets.every((n) => n >= 0 && n <= 255) ? octets : null;
}

function parseIpv6Host(host) {
  if (!host.startsWith('[') || !host.endsWith(']')) return null;
  const halves = host.slice(1, -1).toLowerCase().split('::');
  if (halves.length > 2) return null;
  const parsePart = (part) => {
    if (!part) return [];
    const groups = part.split(':');
    if (groups.some((g) => !/^[0-9a-f]{1,4}$/.test(g))) return null;
    return groups.map((g) => parseInt(g, 16));
  };
  const left = parsePart(halves[0]);
  const right = halves.length === 2 ? parsePart(halves[1]) : [];
  if (!left || !right) return null;
  const missing = 8 - left.length - right.length;
  if (halves.length === 1 ? missing !== 0 : missing < 1) return null;
  return [...left, ...new Array(missing).fill(0), ...right];
}

function isForbiddenOriginIp(host) {
  const badV4 = ([a, b, c, d]) => a === 0 || (a === 169 && b === 254) || (a >= 224 && a <= 239) || (a === 255 && b === 255 && c === 255 && d === 255);
  const v4 = parseIpv4Host(host);
  if (v4) return badV4(v4);
  const v6 = parseIpv6Host(host);
  if (!v6) return false;
  if (v6.every((n) => n === 0)) return true;
  if ((v6[0] & 0xffc0) === 0xfe80 || (v6[0] & 0xfe00) === 0xfc00 || (v6[0] & 0xff00) === 0xff00) return true;
  if (v6[0] === 0 && v6[1] === 0 && v6[2] === 0 && v6[3] === 0 && v6[4] === 0 && v6[5] === 0xffff) {
    return badV4([v6[6] >> 8, v6[6] & 0xff, v6[7] >> 8, v6[7] & 0xff]);
  }
  return false;
}

function isVesselHttpHost(host) {
  if (host === '127.0.0.1' || host === '[::1]') return true;
  const v4 = parseIpv4Host(host);
  if (!v4) return false;
  const [a, b] = v4;
  return a === 10 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31) || (a === 100 && b >= 64 && b <= 127);
}

export function usableOrigin(raw) {
  if (typeof raw !== 'string') return false;
  const text = raw.trim();
  if (!/^https?:\/\/[^/]/i.test(text) || /[\s\x00-\x1f\x7f\\@?#%]/.test(text) || ORIGIN_CREDENTIAL.test(text) || ORIGIN_PRIVATE_REF.test(text)) {
    return false;
  }
  try {
    const url = new URL(text);
    if (!url.hostname || url.port === '0' || url.pathname !== '/' || isForbiddenOriginIp(url.hostname)) return false;
    return url.protocol === 'https:' || (url.protocol === 'http:' && isVesselHttpHost(url.hostname));
  } catch {
    return false;
  }
}

function usableModelUrl(raw) {
  if (typeof raw !== 'string') return null;
  const text = raw.trim();
  if (!/^https?:\/\/[^/]/i.test(text) || /[\s\x00-\x1f\x7f\\@?#%]/.test(text) || ORIGIN_CREDENTIAL.test(text) || ORIGIN_PRIVATE_REF.test(text)) {
    return null;
  }
  try {
    const url = new URL(text);
    if (!url.hostname || url.port === '0' || isForbiddenOriginIp(url.hostname)) return null;
    const allowed = url.protocol === 'https:' || (url.protocol === 'http:' && (isVesselHttpHost(url.hostname) || url.hostname === 'localhost'));
    return allowed ? text : null;
  } catch {
    return null;
  }
}

function joinGuide(ctx) {
  const guide = el('details', null, 'vs-card vs-join-guide');
  const title = el('summary', '如何用桌面舰桥接入当前项目舱');
  const copyStatus = status('');
  const manual = el('pre', null, 'vs-join-manual');
  manual.tabIndex = 0;
  manual.setAttribute('aria-label', '手动复制的入舰信息');
  manual.hidden = true;
  const publicName = (text) => validId(text) && !ORIGIN_PRIVATE_REF.test(text);
  const origin = location.origin;
  const endpoint = usableOrigin(origin) ? new URL(origin).origin : '';
  const project = publicName(ctx.project) ? ctx.project : '';

  async function copy(value, label, feedback = copyStatus) {
    manual.hidden = true;
    try {
      await navigator.clipboard.writeText(value);
      if (!ctx.signal.aborted) feedback.textContent = `已复制${label}。`;
    } catch {
      if (ctx.signal.aborted) return;
      guide.open = true;
      manual.textContent = value;
      manual.hidden = false;
      manual.focus();
      feedback.textContent = '浏览器未允许访问剪贴板。请选择下方内容后手动复制。';
    }
  }

  const facts = el('dl', null, 'vs-join-facts');
  function fact(label, initial) {
    const pair = el('div');
    const value = el('code', initial);
    let current = '';
    const action = button(`复制${label}`, () => { void copy(current, label); });
    const detail = el('dd');
    detail.append(value, action);
    pair.append(el('dt', label), detail);
    facts.append(pair);
    return (text, empty = initial) => {
      current = text;
      value.textContent = text || empty;
      action.disabled = !text;
    };
  }
  const publishEndpoint = fact('舰艇地址', '请从局域网/Tailscale HTTP 或 HTTPS 地址打开项目舱。');
  publishEndpoint(endpoint);
  fact('项目 ID', '项目 ID 不可用于桌面入舰。')(project);
  const publishKey = fact('清理公钥', '正在读取…');
  publishKey('');
  let joinPayload = null;
  let inflight = null;
  const quickStatus = status('');
  const copyConfig = async (feedback) => {
    if (!joinPayload) await prepare();
    if (joinPayload) void copy(JSON.stringify(joinPayload, null, 2), '入舰配置', feedback);
  };
  const quick = button('复制入舰配置', () => { void copyConfig(quickStatus); }, 'vs-join-quick');
  const pack = button('复制入舰配置 JSON', () => { void copyConfig(copyStatus); });
  pack.disabled = true;
  const retry = button('重试入舰配置', () => { void prepare(true); });
  retry.hidden = true;
  const actions = el('div', null, 'vs-join-actions');
  actions.append(quick, retry, quickStatus);

  const body = el('div', null, 'vs-join-body');
  body.append(el('p', '在桌面「连接舰艇」中粘贴入舰配置，再填管理员私发的设备令牌和本机仓库目录。启用清理前，请先与管理员核对公钥。', 'vs-copy'),
    facts, pack, copyStatus, manual);
  guide.append(title, body);

  function prepare(force = false) {
    if (inflight && !force) return inflight;
    if (joinPayload && !force) return Promise.resolve();
    inflight = (async () => {
      retry.hidden = true;
      quick.disabled = pack.disabled = true;
      quickStatus.textContent = '正在准备入舰配置。';
      const serverJoin = await ctx.request('/api/vessel/join-info').catch(() => null);
      if (ctx.signal.aborted) return;
      const serverEndpoint = serverJoin?.schema === 'bridge-vessel-join-v1' && usableOrigin(serverJoin.vessel_url)
        ? new URL(serverJoin.vessel_url).origin : '';
      const vesselUrl = endpoint || serverEndpoint;
      let publicKey, repo = '';
      if (serverEndpoint) {
        publicKey = serverJoin.clean_signing_key;
        const matched = items(serverJoin.projects).find((row) => row?.project_id === project);
        const repoParts = typeof matched?.repo === 'string' ? matched.repo.split('/') : [];
        if (repoParts.length && repoParts.length <= 2 && repoParts.every(publicName)) repo = matched.repo;
      } else {
        const [result, git] = await Promise.all([
          ctx.request('/api/vessel/clean/public-key').catch(() => null),
          endpoint && project ? ctx.request('/api/status').catch(() => null) : null,
        ]);
        if (ctx.signal.aborted) return;
        publicKey = result?.public_key;
        const name = items(git?.data?.projects_live?.git?.repos).find((row) => row?.name === project)?.gitmeta?.repo;
        if (publicName(name)) repo = name;
      }
      const key = typeof publicKey === 'string' && /^[0-9a-f]{64}$/i.test(publicKey) ? publicKey.toLowerCase() : '';
      publishEndpoint(vesselUrl);
      publishKey(key, '公钥暂不可用。请向管理员确认。');
      if (!vesselUrl || !project || !repo) {
        quickStatus.textContent = !vesselUrl
          ? '当前地址不可用于桌面入舰，请改用受信任的 HTTPS、局域网或 Tailscale 地址。'
          : '入舰配置暂不可用。重试或向管理员核对舰艇地址与仓库标识。';
        retry.hidden = false;
        return;
      }
      const serverIntel = serverEndpoint && typeof serverJoin.intel_url === 'string' && usableOrigin(serverJoin.intel_url)
        ? new URL(serverJoin.intel_url).origin : null;
      const model = typeof serverJoin?.local_llm_model === 'string' ? serverJoin.local_llm_model.trim() : '';
      joinPayload = {
        schema: 'bridge-vessel-join-v1',
        vessel_url: vesselUrl,
        intel_url: serverIntel,
        local_llm_url: serverEndpoint ? usableModelUrl(serverJoin.local_llm_url) : null,
        local_llm_model: serverEndpoint && model && model.length <= 128 && !/[\s\x00-\x1f\x7f]/.test(model) &&
          !ORIGIN_CREDENTIAL.test(model) && !ORIGIN_PRIVATE_REF.test(model) ? model : null,
        clean_signing_key: key || null,
        projects: [{ project_id: project, repo }],
      };
      quick.disabled = pack.disabled = false;
      quickStatus.textContent = '';
    })().finally(() => { inflight = null; });
    return inflight;
  }
  guide.addEventListener('toggle', () => { if (guide.open) void prepare(); });
  return { guide, actions };
}

function overview(data, totals, unassigned, ctx, openTab, canWrite) {
  const project = data.project;
  const grid = el('div', null, 'vs-grid vs-overview');
  const head = el('section', null, 'vs-card vs-brief');
  const bar = el('div', null, 'vs-brief-head');
  bar.append(el('h2', '项目概览'));
  const join = Object.hasOwn(levels, project.access) ? joinGuide(ctx) : null;
  if (join) bar.append(join.actions);
  head.append(bar);
  if (project.intro) head.append(el('p', project.intro, 'vs-copy'));

  const facts = el('dl', null, 'vs-facts vs-brief-data');
  function fact(label, value) {
    const pair = el('div');
    const detail = el('dd', value);
    pair.append(el('dt', label), detail);
    facts.append(pair);
    return detail;
  }
  const recent = items(data.branches).find((row) => typeof row?.ref === 'string' && row.ref.startsWith('refs/heads/'));
  const branch = fact('最近分支', recent ? shortRef(recent.ref) : project.git_missing ? 'Git 正本未接入' : '暂无分支');
  if (recent) branch.classList.add('vs-brief-ref');
  const sha = typeof recent?.head_sha === 'string' ? recent.head_sha : '';
  const commit = fact('最近提交', sha ? sha.slice(0, 12) : '暂无提交');
  if (sha) { commit.classList.add('vs-brief-ref'); commit.title = sha; }
  const incoming = fact('待我接', '正在读取…');
  const outgoing = fact('等对方接', '正在读取…');
  const topics = el('span', '', 'vs-muted');
  const updated = recent?.at > 0 && formatTs(recent.at);
  const files = data.files?.status === 'ok' ? `共享文件 ${number.format(data.files.entries)} 项 · ${bytes(data.files.bytes)}` : null;
  const meta = [updated ? `最近提交于 ${updated}` : null,
    project.default_ref ? `默认分支 ${shortRef(project.default_ref)}` : null, files].filter(Boolean);
  const links = el('div', null, 'vs-brief-links');
  links.append(button('查看分支', () => openTab(1)), button('进入项目群聊', () => openTab(3)), topics);
  if (!ORIGIN_CREDENTIAL.test(ctx.project)) links.append(phoneLink('手机看任务', phoneHash(ctx.project)));
  const feedback = status('正在读取项目活动。', true);
  const retry = button('重试活动', () => { void refreshActivity(); });
  const activity = el('div', null, 'vs-brief-activity');
  activity.append(feedback, retry);
  head.append(facts, links, ...(meta.length ? [el('p', meta.join(' · '), 'vs-muted')] : []), activity);
  let activityTicket = 0;
  async function refreshActivity() {
    const ticket = ++activityTicket;
    retry.hidden = true;
    feedback.textContent = '正在读取项目活动。';
    busy(feedback, true);
    const base = '/v1/projects/' + encodeURIComponent(ctx.project);
    const results = await Promise.allSettled([ctx.request(base + '/help?offset=0'), ctx.request(base + '/threads')]);
    if (ctx.signal.aborted || ticket !== activityTicket) return;
    busy(feedback, false);
    const page = results[0].value;
    const cards = Array.isArray(page) ? page : page?.offset === 0 && Array.isArray(page.items) ? page.items : null;
    const partial = Array.isArray(page) ? page.length >= 100 : page?.complete !== true;
    const threads = Array.isArray(results[1].value) ? results[1].value : null;
    for (const [node, key] of [[incoming, 'to_member'], [outgoing, 'from_member']]) {
      if (!cards || !ctx.memberId) { node.textContent = '暂不可用'; continue; }
      const rows = cards.filter(row => row?.status === 'offered' && row[key] === ctx.memberId);
      if (!rows.length) { node.textContent = partial ? '本页暂无' : '0'; continue; }
      const jump = button(number.format(rows.length) + (partial ? '+ · 查看' : ' · 查看'), () => openTab(3, rows[0].work_id), 'vs-card-count');
      jump.setAttribute('aria-label', node.previousElementSibling.textContent + ' ' + jump.textContent);
      node.replaceChildren(jump);
    }
    topics.textContent = '活跃话题 ' + (threads ? number.format(threads.filter((row) => Number.isSafeInteger(row?.id) && row.id > 0).length) : '暂不可用');
    topics.title = '项目群聊最近一页，最多 50 个话题';
    if (!cards || !threads) {
      feedback.textContent = readFailure(results.find((row) => row.status === 'rejected')?.reason, '项目活动');
      retry.hidden = false;
    } else {
      feedback.textContent = [
        !ctx.memberId && !ctx.readOnly ? '暂时无法确认当前成员，请刷新页面后再查看金卡。'
          : partial ? '金卡仅统计当前页。' : '',
        threads.length === 50 ? '话题显示最近 50 个，更多请打开项目群聊。' : '',
      ].join('');
    }
  }
  void refreshActivity();

  const weeklyHost = el('section', null, 'vs-card');
  const weeklyGuard = createGuardConfirmDialog(ctx);
  const disposeWeekly = mountPodWeekly(weeklyHost, {
    project: ctx.project,
    request: ctx.request,
    onUnauthorized: ctx.onUnauthorized,
    guard: weeklyGuard,
    signal: ctx.signal,
    canWrite,
    readOnly: ctx.readOnly,
    fallbackReports: items(data.weekly_reports),
    onOpenPlugins: () => openTab(5),
  });
  grid.append(head, weeklyHost);
  if (join) grid.append(join.guide);
  if (totals) {
    const fields = [['迁移项目', 'projects'], ['工程手册', 'guides'], ['图谱术语', 'terms'], ['公开 Skill', 'skills'], ['历史工作流', 'workflows'], ['历史周报', 'weekly'], ['附件清单', 'attachments']];
    const stat = el('dl', null, 'vs-facts vs-totals');
    for (const [label, key] of fields) {
      if (!Number.isSafeInteger(totals[key])) continue;
      const pair = el('div');
      pair.append(el('dt', label), el('dd', number.format(totals[key])));
      stat.append(pair);
    }
    const archive = block('迁移档案', stat);
    archive.classList.add('vs-overview-archive');
    if (unassigned.length) {
      const untouched = el('details');
      untouched.append(el('summary', `未归属附件 · ${unassigned.length} 项`), list(unassigned, '', (path) => [el('span', path)]));
      archive.append(untouched);
    }
    grid.append(archive);
  }
  return { node: grid, dispose: disposeWeekly, refreshActivity };
}

const POW_CHECKS = [['commit', '提交祖先链'], ['test', '验收测试'], ['diff_scope', '变更范围'], ['blind_reviews', '跨厂双盲审查']];

export function describeTaskPow(task) {
  const checks = task?.pow?.checks || {};
  // 按档位数：轻档（自己办的卡）不要独立审查，只数前三项；标准档（给别人的卡）和严格档一样数四项，
  // 标准档的第四项是出卡人的一次审查。
  const light = task?.tier === 'light' || checks.reviews_required === false;
  const required = light ? POW_CHECKS.slice(0, 3)
    : (task?.tier === 'standard' ? [...POW_CHECKS.slice(0, 3), ['blind_reviews', '审查']] : POW_CHECKS);
  const total = required.length;
  const passed = required.filter(([key]) => checks[key] === true).length;
  const ready = Boolean(task?.pow?.ready) && passed === total;
  const expired = passed === total && !ready;
  const label = total === 4 ? '四项' : '三项';
  const summary = ready ? `${label}验证通过` : (expired ? `${label}记录已过期 · 待复验` : `${passed} / ${total} 项已通过`);
  const lamps = required.map(([key, label]) => {
    const ok = checks[key] === true;
    const pass = ready && ok;
    const state = pass ? '通过' : (ok ? (expired ? '已过期' : '已记录') : '待验');
    return { key, label, ok, pass, text: `${label} · ${state}`, className: pass ? 'vs-pass' : 'vs-muted' };
  });
  return { passed, ready, expired, summary, lamps };
}

function branches(data, ctx, canWrite) {
  const refs = (rows, empty) => list(items(rows), empty, (row) => [el('span', shortRef(row.ref)), el('code', row.head_sha?.slice(0, 12) || '—')]);
  const result = el('div', null, 'vs-grid');
  result.append(block('Git 分支', refs(data.branches, data.project.git_missing ? '此项目尚未挂载 Git 正本。' : '暂无分支。')),
    block('交回分支', refs(data.handbacks, '暂无交回分支。')));
  result.append(block('任务与 Proof of Work', list(items(data.tasks), '暂无附带正式 PoW 的任务。', (task) => {
    const row = el('div', null, 'vs-task');
    row.append(el('h3', task.title), el('code', task.work_id));
    if (exactWork(task.work_id) && !ORIGIN_CREDENTIAL.test(ctx.project)) row.append(phoneLink('手机查看', phoneHash(ctx.project, task.work_id)));
    const pow = describeTaskPow(task);
    if (pow.expired) row.append(el('p', pow.summary, 'vs-missing'));
    const checks = el('div', null, 'vs-checks');
    for (const item of pow.lamps) {
      checks.append(el('span', item.text, item.className));
    }
    row.append(checks);
    return [row];
  })));
  result.append(handoverPanel(ctx, canWrite), callsTimelinePanel(ctx, data));
  if (data.branches_truncated) result.append(el('p', '只显示最近 200 条分支。', 'vs-muted'));
  return result;
}

export function missingAttachment(row) {
  return row?.kind === 'missing' || row?.status === 'missing' || row?.available === false;
}

function sharedFiles(ctx) {
  const content = status('正在读取共享文件。', true);
  let ticket = 0;
  const url = (path) => query('/api/vessel/files', { project: ctx.project, path });
  async function browse(path) {
    const current = ++ticket;
    content.textContent = '正在读取共享文件。';
    busy(content, true);
    try {
      const data = await ctx.request(url(path));
      if (ctx.signal.aborted || ticket !== current) return;
      busy(content, false);
      const bar = el('div', null, 'vs-toolbar');
      bar.append(el('code', path || '项目根目录'));
      if (path) bar.append(button('上一级', () => browse(path.split('/').slice(0, -1).join('/'))));
      content.replaceChildren(bar, list(items(data.entries), '此目录暂无共享文件。', (row) => {
        if (missingAttachment(row)) return [el('span', row.name || '历史附件'), el('small','文件缺失 · 不可下载','vs-missing')];
        const target = [path, row.name].filter(Boolean).join('/');
        if (row.kind === 'directory') return [button(row.name, () => browse(target), 'vs-link'), el('small', '目录')];
        const name = ctx.readOnly ? el('span', row.name) : el('a', row.name);
        if (!ctx.readOnly) name.href = `${url(target)}&download=1`;
        return [name, el('code', bytes(row.size), 'vs-size')];
      }));
    } catch (cause) {
      if (ctx.signal.aborted || ticket !== current) return;
      busy(content, false);
      content.replaceChildren(el('span', failed(cause)), button('重试', () => browse(path)));
    }
  }
  void browse('');
  return block('共享文件', content);
}

function cleanup(ctx, canWrite) {
  if (!canWrite) return block('舰桥授权清理', el('p', '当前权限为只读。清理请求由已获本机舰桥目录授权的成员发起。', 'vs-muted'));
  const device = el('input');
  device.required = true;
  device.maxLength = 80;
  const label = el('label', '舰桥设备 ID');
  label.append(device);
  const form = el('form', null, 'vs-toolbar');
  form.append(label, el('button', '读取已授权文件'));
  const feedback = status('请先在本机舰桥登记授权目录。');
  const files = el('div');
  const dialog = el('dialog');
  const approval = el('form');
  approval.method = 'dialog';
  const names = el('ul', null, 'vs-list');
  const confirm = el('button', '发送确认金卡', 'vs-gold');
  confirm.value = 'send';
  const cancel = el('button', '取消');
  cancel.value = 'cancel';
  cancel.autofocus = true;
  approval.append(el('h3', '确认清理请求'), el('p', '所选文件由机主确认后搬到该盘的待删除目录。'), names, cancel, confirm);
  dialog.append(approval);
  dialog.setAttribute('aria-label', '确认清理请求');
  const send = el('button', '生成清理金卡', 'vs-gold');
  send.type = 'button';
  send.disabled = true;
  const receipt = button('刷新回执', async () => {
    if (!card || receipt.disabled) return;
    receipt.disabled = true;
    try {
      const value = await ctx.request(query('/api/vessel/clean/card', card));
      feedback.textContent = `金卡 ${value.id} · ${value.state}`;
    } catch (cause) { feedback.textContent = failed(cause); }
    finally { receipt.disabled = false; }
  });
  receipt.hidden = true;
  let target = '', card = null, approvalDraft = null;
  const selected = () => [...files.querySelectorAll('input:checked')].map((input) => input.value);
  function clear() { target = ''; files.replaceChildren(); send.disabled = true; }
  device.addEventListener('input', clear);
  files.addEventListener('change', () => { send.disabled = selected().length === 0; });
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    const who = device.value.trim();
    clear();
    if (!validId(who)) { feedback.textContent = '请输入有效的舰桥设备 ID。'; return; }
    const submit = form.querySelector('button');
    if (submit.disabled) return;
    submit.disabled = true;
    feedback.textContent = '正在核对设备目录授权。';
    busy(feedback, true);
    try {
      const got = await ctx.request(query('/api/vessel/clean/files', { device: who, limit: 50 }));
      if (ctx.signal.aborted || who !== device.value.trim()) return;
      target = who;
      files.replaceChildren(list(items(got.rows), '没有可选的已授权文件。', (row) => {
        const label = el('label', null, 'vs-file-choice');
        const check = el('input');
        check.type = 'checkbox';
        check.value = row.path;
        label.append(check, el('span', row.path), el('code', bytes(row.size), 'vs-size'));
        return [label];
      }));
      feedback.textContent = `${got.total ?? 0} 项已授权${got.more ? ' · 显示前 50 项' : ''}`;
    } catch (cause) { feedback.textContent = failed(cause); }
    finally { submit.disabled = false; busy(feedback, false); }
  });
  send.onclick = () => {
    const paths = selected();
    if (!target || !paths.length) return;
    approvalDraft = { device: target, paths };
    names.replaceChildren(...paths.map((path) => el('li', path)));
    dialog.returnValue = '';
    dialog.showModal();
  };
  dialog.addEventListener('close', async () => {
    const approved = approvalDraft;
    approvalDraft = null;
    if (dialog.returnValue !== 'send' || !approved || approved.device !== target || ctx.signal.aborted) return;
    const body = { action: 'trash', items: approved.paths.map((path) => ({ path })) };
    send.disabled = true;
    try {
      const value = await ctx.request(query('/api/vessel/clean/request', { device: approved.device }), { method: 'POST', body });
      card = { device: approved.device, id: value.id };
      receipt.hidden = false;
      feedback.textContent = `金卡 ${value.id} · 等待机主本机确认`;
      clear();
    } catch (cause) { feedback.textContent = failed(cause); }
    finally { send.disabled = !selected().length; }
  });
  ctx.signal.addEventListener('abort', () => { if (dialog.open) dialog.close(); }, { once: true });
  return block('舰桥授权清理', form, files, send, receipt, feedback, dialog);
}

async function rpc(ctx, method, params) {
  const result = await ctx.request('/mcp', { method: 'POST', body: { jsonrpc: '2.0', id: 1, method, params } });
  if (result.jsonrpc !== '2.0' || result.id !== 1 || !result.result || result.error) throw new Error('MCP response unavailable');
  return result.result;
}

async function resource(ctx, uri) {
  const result = await rpc(ctx, 'resources/read', { uri });
  const content = items(result.contents).find((item) => item.uri === uri);
  if (!content) throw new Error('MCP resource unavailable');
  return content.mimeType === 'application/json' ? JSON.parse(content.text) : content.text;
}

function safeLink(url, label) {
  const href = safePublicUrl(url);
  if (!href) return el('span',label);
  const link = el('a',label);
  link.href = href;
  link.target = '_blank';
  link.rel = 'noopener noreferrer';
  return link;
}

function radar(data) {
  const upstream = data.upstream?.host ?? data.upstream?.ubuntu ?? Object.values(data.upstream || {})[0];
  const row = (item) => {
    const entry = el('div');
    entry.append(safeLink(item.url || item.link, item.title || item.subject || item.name || item.handle || item.repo || '公开记录'));
    const summary = item.summary || item.role || item.method;
    if (summary) entry.append(el('p', summary, 'vs-muted'));
    return [entry];
  };
  const output = el('div', null, 'vs-grid');
  output.append(block('公开简报', list([...items(upstream?.feed_items), ...items(data.pioneers?.dispatches)], '暂无公开简报。', row)),
    block('实践者与上游', list([...items(data.pioneers?.pioneers), ...items(upstream?.recent_commits)], '暂无实践者或上游动态。', row)),
    block('灵感池', list(items(data.ideas), '暂无灵感。', row)));
  return output;
}

function intelligence(ctx, archive) {
  const display = el('div');
  const notice = status('正在读取知识库。', true);
  const toolbar = el('div', null, 'vs-toolbar vs-intel-tabs');
  const form = el('form', null, 'vs-toolbar');
  const input = el('input');
  input.placeholder = '关键词或文档标题';
  input.setAttribute('aria-label', '知识库关键词');
  input.maxLength = 256;
  const scope = el('select');
  scope.setAttribute('aria-label', '知识库范围');
  scope.append(new Option('当前项目', ctx.project));
  if (validId(archive?.guide_project)) scope.append(new Option('工程手册', archive.guide_project));
  form.append(scope, input, el('button', '检索'));
  const modes = ['知识检索', '标题树', 'Skill', '风向'];
  let mode = 1, ticket = 0;
  const buttons = modes.map((label, index) => button(label, () => { mode = index; void read(); }));
  toolbar.append(...buttons, button('刷新', () => read()));
  const panel = el('div', null, 'vs-intelligence');
  panel.append(toolbar, form, notice, display);
  const archivePanel = el('details', null, 'vs-card vs-archive');
  if (archive) {
    const guideRows = items(archive.guides);
    const terms = items(archive.terms);
    const group = (title, rows) => {
      const detail = el('details');
      detail.append(el('summary', title), list(rows, '暂无记录。', (row) => [el('span', row.path || row.term)]));
      return detail;
    };
    archivePanel.append(el('summary', '迁移手册与知识图谱目录'), group(`工程手册 · ${guideRows.length} 份`, guideRows),
      group(`当前项目图谱 · ${terms.length} 个术语`, terms));
    panel.append(archivePanel);
  }

  async function read() {
    const active = ++ticket;
    const currentMode = mode;
    const project = scope.value;
    const q = input.value.trim();
    buttons.forEach((tab, i) => tab.setAttribute('aria-pressed', String(i === currentMode)));
    form.hidden = currentMode > 1;
    archivePanel.hidden = currentMode > 1;
    display.replaceChildren();
    notice.textContent = '正在读取共享资料。';
    busy(notice, true);
    try {
      let node;
      if (currentMode === 3) node = radar(await resource(ctx, `vessel://radar/${ctx.project}`));
      else if (currentMode === 2) {
        const base = `vessel://skills/${ctx.project}`;
        const [locked, catalog] = await Promise.all([resource(ctx, `${base}/skills.lock`), resource(ctx, `${base}/migrated-catalog`)]);
        node = el('div', null, 'vs-grid');
        node.append(block('skills.lock', list(items(locked.skills), '暂无已固定版本的公开 Skill。', (row) => [el('span', row.id), el('code', `${row.version} · ${row.license} · ${row.sha256}`)])),
          block('迁移公开 Skill', list(items(catalog.entries), '暂无公开 Skill 目录。', (row) => [el('span', row.id), el('code', `${row.version} · ${row.license}`)])));
      } else if (currentMode === 0 && !q) {
        notice.textContent = '输入关键词，再检索当前授权范围。';
        busy(notice, false);
        return;
      } else {
        const name = currentMode === 0 ? 'search_kb' : 'read_kb_tree';
        const result = currentMode === 1 && !q ? await resource(ctx, `vessel://kb/${project}`) :
          (await rpc(ctx, 'tools/call', { name, arguments: { project_id: project, query: q, limit: 20 } })).structuredContent;
        node = block(currentMode === 0 ? '检索结果' : '文档标题树', list(items(result.hits), '当前范围没有匹配的公开正文。', (row) => {
          const entry = el('details');
          entry.append(el('summary', items(row.trail).join(' / ') || row.path), el('code', row.path), el('p', row.excerpt, 'vs-copy'));
          if (row.recall_id && validRecallId(row.recall_id)) {
            entry.append(recallExpander(ctx, row.recall_id, project, row.total_bytes || 0));
          }
          return [entry];
        }));
      }
      if (active === ticket && !ctx.signal.aborted) { display.replaceChildren(node); notice.textContent = ''; busy(notice, false); }
    } catch (cause) { if (active === ticket && !ctx.signal.aborted) { notice.textContent = failed(cause); busy(notice, false); } }
  }
  form.addEventListener('submit', (event) => { event.preventDefault(); void read(); });
  scope.onchange = () => read();
  void read();
  return panel;
}

/** The host transport honors no-store and supplies the link identity for desktop help actions. */
// 只有显式的任务链接进入简页。缩放窗口不会卸载电脑端正在编辑的面板。
const phoneTabs = { summary: '进度', result: '结果', discussion: '讨论' };
const cardStages = { open: '待接单', doing: '已接单', verify: '已交回，待验收', merged: '已合并' };
// 和桌面及舰艇任务查询使用同一个公历范围，避免把无效日期误报成连接失败。
function exactWork(value) {
  if (typeof value !== 'string') return false;
  const match = /^wk-(\d{4})(\d{2})(\d{2})-(?:[01]\d|2[0-3])[0-5]\d-[0-9a-f]{4}$/.exec(value);
  if (!match || match[1] === '0000') return false;
  const [, year, month, day] = match;
  return new Date(`${year}-${month}-${day}T00:00:00Z`).getUTCDate() === Number(day);
}
const projectHash = project => prefix + new URLSearchParams({ project });
const phoneHash = (project, work_id, tab = 'summary') =>
  prefix + new URLSearchParams(work_id ? { project, work_id, tab } : { project, tab: 'tasks' });

function phoneRoute(hash) {
  if (!hash.startsWith(prefix)) return null;
  const params = new URLSearchParams(hash.slice(prefix.length));
  const project = projectFromHash(hash), work = params.get('work_id'), tab = params.get('tab');
  // 项目舱页签也使用 tab。工作号一旦出现，必须走下面的单卡校验。
  if (!params.has('work_id') && params.getAll('tab').length <= 1 && tab !== 'tasks' && !Object.hasOwn(phoneTabs, tab)) return null;
  const valid = validId(project) && !ORIGIN_CREDENTIAL.test(project) && params.getAll('tab').length === 1 &&
    (tab === 'tasks' ? params.size === 2 : params.size === 3 && Object.hasOwn(phoneTabs, tab) && exactWork(work));
  return { project, work, tab, valid };
}

function phoneLink(label, href) {
  const node = el('a', label);
  node.href = href;
  return node;
}

function isCard(row, project, work) {
  return row?.card_type === 'vessel-help' && exactWork(work) && row.work_id === work &&
    (row.project_id === undefined || row.project_id === project) &&
    validId(row.from_member) && validId(row.to_member) && typeof row.goal === 'string' &&
    Number.isSafeInteger(row.thread_id) && row.thread_id > 0 && Object.hasOwn(cardStages, row.stage) &&
    row.status === ({ open:'offered', doing:'accepted', verify:'returned', merged:'returned' })[row.stage];
}

function taskList(page, project, saved) {
  const field = el('input');
  field.type = 'search';
  field.autocomplete = 'off';
  field.placeholder = '输入标题、成员或完整工作号';
  field.value = saved.filter || '';
  const label = el('label', '筛选任务或按工作号直达');
  label.append(field);
  const form = el('form', null, 'vs-toolbar');
  const open = el('button', '按号打开');
  open.type = 'submit';
  const rows = el('div');
  const count = status('');
  const render = () => {
    saved.filter = field.value;
    const value = field.value.trim();
    open.disabled = !exactWork(value);
    const matched = page.items.filter(card =>
      [card.goal, card.work_id, card.from_member, card.to_member].some(v => v.toLowerCase().includes(value.toLowerCase())));
    count.textContent = (page.complete ? '全部可见卡片' : '仅当前页，旧卡可按号打开') + ' · 匹配 ' + matched.length + ' 张';
    rows.replaceChildren(list(matched, '当前页没有匹配的任务。', card => [
      phoneLink(card.goal, phoneHash(project, card.work_id)), el('code', card.work_id),
      el('span', card.to_member + ' · ' + cardStages[card.stage], 'vs-muted'),
    ]));
  };
  field.addEventListener('input', render);
  form.addEventListener('submit', e => {
    e.preventDefault();
    if (!open.disabled) location.hash = phoneHash(project, field.value.trim());
  });
  form.append(label, open);
  render();
  return block('项目任务', form, count, rows);
}

function cardSummary(card, task, tab) {
  if (tab === 'summary') {
    if (!card) return block('当前进度', el('p', task.merged ? '已合并' : task.head_sha ? '已交回，尚未合并' : '尚未交回'));
    const summary = block('当前进度', el('p', card.from_member + ' → ' + card.to_member),
      el('p', cardStages[card.stage] + (task ? '' : ' · 讨论帮忙卡')));
    if (typeof card.progress?.text === 'string') {
      summary.append(el('h3', '接卡人的最近回复 · ' + formatTs(card.progress.at)), el('p', card.progress.text, 'vs-copy'));
    }
    return summary;
  }
  const result = block('交回结果');
  if (!task) {
    result.append(el('p', '讨论帮忙卡没有工程验收记录。请查看原讨论。'));
  } else if (!task.head_sha) {
    result.append(el('p', '还未查到交回提交。'));
  } else {
    result.append(el('code', '提交 ' + task.head_sha.slice(0, 12)), el('p', task.merged ? '已合并' : '尚未合并'));
    if (card?.proof?.head_sha === task.head_sha && typeof card.proof.summary === 'string') {
      result.append(el('p', card.proof.summary, 'vs-copy'));
    }
    if (task.pow?.checks && typeof task.pow.ready === 'boolean') {
      const checked = describeTaskPow(task);
      result.append(el('p', checked.summary), list(checked.lamps, '', row => [el('span', row.text, row.className)]));
    }
  }
  return result;
}

function messageNode(line) {
  const node = el('article');
  node.append(el('h3', line.author + ' · ' + formatTs(line.created_at)),
    el('p', line.kind === 'receipt' ? '收到交回回执。' : line.text, 'vs-copy'));
  return node;
}

// 只留未确认的随机请求号。账号、项目、卡、讨论和正文一起参与摘要，不把草稿写进浏览器存储。
async function replyAttempt(key, text, member) {
  const hex = bytes => Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('');
  const body = { text, expected_member: member, request_id: 'reply-' + hex(crypto.getRandomValues(new Uint8Array(16))) };
  // 普通局域网 HTTP 可能没有 Web Crypto 摘要，只在当前页面内复用请求号。
  if (crypto.subtle) {
    try {
      const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(JSON.stringify([key, text])));
      const slot = 'vessel-pending-reply-' + hex(new Uint8Array(hash));
      const prior = sessionStorage.getItem(slot);
      if (/^reply-[a-f0-9]{32}$/.test(prior)) body.request_id = prior;
      else sessionStorage.setItem(slot, body.request_id);
      return { body, slot };
    } catch {}
  }
  return { body };
}

function replyForm(ctx, path, thread, messages, lines) {
  const { project, route, drafts, signal, member, confirmAccess, request, denied } = ctx;
  const key = JSON.stringify([member, project, route.work, thread]);
  const draft = drafts.get(key) || { value: '' };
  drafts.set(key, draft);
  const form = el('form', null, 'pod-form-stack');
  const label = el('label', '回复原讨论');
  const input = el('textarea');
  input.rows = 3;
  input.autocomplete = 'off';
  input.value = draft.value;
  label.append(input);
  const submit = el('button', '发送回复', 'vs-gold');
  const info = status('只发送文字，不会批准或执行任务。');
  const bytes = new TextEncoder();
  let sending = false, composing = false;
  function refresh() {
    draft.value = input.value;
    const text = draft.value.trim();
    const tooLong = bytes.encode(text).length > 8192;
    submit.disabled = !text || sending || tooLong || composing;
    if (tooLong) info.textContent = '回复超出 8192 字节，请缩短后再发。';
    else if (!sending) info.textContent = draft.attempt?.body.text === text ? '上次发送未确认，可用原请求重试。' : '只发送文字，不会批准或执行任务。';
  }
  input.addEventListener('compositionstart', () => { composing = true; refresh(); });
  input.addEventListener('compositionend', () => {
    setTimeout(() => { if (!signal.aborted) { composing = false; refresh(); } }, 0);
  });
  input.addEventListener('input', refresh);
  input.addEventListener('keydown', event => {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.isComposing && event.keyCode !== 229 && !composing) {
      event.preventDefault();
      if (!submit.disabled) form.requestSubmit();
    }
  });
  form.addEventListener('submit', async event => {
    event.preventDefault();
    if (signal.aborted || sending || composing || submit.disabled) return;
    const text = input.value.trim();
    if (!text || bytes.encode(text).length > 8192) return;
    sending = input.readOnly = submit.disabled = true;
    info.textContent = '正在发送…';
    let outcome = '未确认发送结果。请用原文重试，同一请求只记一次。';
    try {
      if (!await confirmAccess()) return;
      const fresh = await request(ctx.cardPath);
      if (signal.aborted) return;
      if (!isCard(fresh, project, route.work) || fresh.thread_id !== thread || fresh.task !== ctx.task) return denied();
      if (draft.attempt?.body.text !== text) draft.attempt = await replyAttempt(key, text, member);
      if (signal.aborted) return;
      const attempt = draft.attempt;
      const reply = await request(path, { method: 'POST', body: attempt.body });
      if (!await confirmAccess()) return;
      if (reply?.author !== member || reply.kind !== 'member' || reply.text !== text ||
          !Number.isSafeInteger(reply.id) || reply.id <= 0) return;
      if (!lines.some(line => line.id === reply.id)) {
        lines.push(reply);
        messages.append(messageNode(reply));
      }
      input.value = '';
      if (attempt.slot) {
        try { sessionStorage.removeItem(attempt.slot); } catch {}
      }
      draft.attempt = undefined;
      outcome = '已回复原讨论。';
    } catch (cause) {
      if (signal.aborted) return;
      // 内容被拒收和换号可能同为 403。先向目录核实，避免误清其他讨论的草稿。
      if ([401,403,404,409].includes(cause?.status) && !await confirmAccess()) return;
      if (cause?.status === 401) outcome = '原讨论未能核实登录状态。草稿已保留。';
      if (cause?.status === 403) outcome = '这条回复未获准发送，请核对内容或项目权限。草稿已保留。';
      if (cause?.status === 404) outcome = '原讨论暂时不可用。草稿已保留。';
      if (cause?.status === 409) outcome = '回复需要另行确认。请回项目页查看原讨论。';
    } finally {
      if (!signal.aborted) {
        sending = input.readOnly = false;
        refresh();
        info.textContent = outcome;
      }
    }
  });
  form.append(label, info, submit);
  refresh();
  return form;
}

async function mountPhone(main, ctx) {
  const { signal, project, route, member, request, saved, denied, confirmAccess, retry } = ctx;
  const { work, tab } = route;
  const back = phoneLink('返回项目页', projectHash(project));
  const fallback = message => {
    if (!signal.aborted) main.replaceChildren(podState(message, { retry }), back);
  };
  if (!route.valid) return fallback('任务链接无效，请从项目页重新打开。');
  if (!validId(member)) return fallback('当前版本无法核实账号，请回到已授权的项目页。');
  const endpoint = '/v1/projects/' + encodeURIComponent(project);
  const shell = el('div', null, 'vs-phone');
  const heading = el('div', null, 'vs-brief-head');
  const identity = el('div', null, 'vs-phone-id');
  identity.append(el('h1', project));
  if (work) identity.append(el('code', work));
  heading.append(identity, work ? phoneLink('返回任务列表', phoneHash(project)) : back);
  shell.append(heading);
  const unsupported = '当前版本无法核实这张卡。请回到已授权的项目页。';
  try {
    if (!work) {
      const page = await request(endpoint + '/cards?offset=0');
      if (!await confirmAccess()) return;
      if (!Array.isArray(page?.items) || page.offset !== 0 || !Number.isSafeInteger(page.limit) || page.limit < 1 ||
          page.items.length > page.limit || typeof page.complete !== 'boolean' ||
          (page.complete && page.next_offset !== null) ||
          !page.items.every(row => isCard(row, project, row?.work_id))) return fallback('无法核实任务列表，请回到项目页。');
      shell.append(taskList(page, project, saved));
    } else {
      const cardPath = endpoint + '/cards/' + encodeURIComponent(work);
      // 单独创建的工程任务可能没有帮忙卡。只在明确的 404 下核对同一工作号的任务板记录。
      let standalone = false;
      const [card, data] = await Promise.all([
        request(cardPath).catch(cause => {
          if (cause?.status !== 404) throw cause;
          standalone = true;
          return null;
        }),
        request(query(api, { project, work_id: work })),
      ]);
      if (signal.aborted) return;
      if (data?.member_id && data.member_id !== member ||
          data?.project?.project_id === project && data.project.access !== ctx.access) return denied();
      if (data?.ok !== true || data.member_id !== member || data.project?.project_id !== project ||
          data.project.access !== ctx.access || (!standalone && !isCard(card, project, work)) ||
          data.task_page?.work_id !== work || data.task_page.offset !== 0 || data.task_page.limit !== 1 ||
          data.task_page.complete !== true || data.task_page.next_offset !== null ||
          !Array.isArray(data.tasks) || (standalone ? data.tasks.length !== 1 :
            typeof card.task !== 'boolean' || data.tasks.length !== Number(card.task))) return fallback(unsupported);
      const task = data.tasks[0];
      if ((standalone || card.task) && (task?.work_id !== work || !validId(task.worker) ||
          (!standalone && task.worker !== card.to_member) || typeof task.merged !== 'boolean' ||
          typeof task.head_sha !== 'string' || (task.head_sha && !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(task.head_sha)) ||
          task.merged && !task.head_sha) || card?.stage === 'merged' && !task?.merged) return fallback(unsupported);
      const nav = el('nav', null, 'vs-brief-links');
      nav.setAttribute('aria-label', '任务详情');
      for (const [next, label] of Object.entries(phoneTabs)) {
        const link = phoneLink(label, phoneHash(project, work, next));
        if (tab === next) link.setAttribute('aria-current', 'page');
        nav.append(link);
      }
      shell.append(block(standalone ? '工程验收任务' : card.goal, nav));
      if (standalone && tab === 'discussion') {
        if (!await confirmAccess()) return;
        shell.append(block('讨论', el('p','没有可访问的关联讨论。')));
      } else if (tab === 'discussion') {
        const path = endpoint + '/threads/' + card.thread_id + '/messages';
        const lines = await request(path);
        if (!await confirmAccess()) return;
        if (!Array.isArray(lines) || lines.length > 75 || !lines.every(line =>
          Number.isSafeInteger(line?.id) && line.id > 0 && typeof line.text === 'string' &&
          typeof line.author === 'string' && ['member','bot','receipt'].includes(line.kind))) return fallback(unsupported);
        const messages = el('div', null, 'vs-messages');
        for (const line of lines) messages.append(messageNode(line));
        const discussion = block('原讨论', el('p', '最近 75 条以内的消息', 'vs-muted'), messages);
        if (ctx.canReply) discussion.append(replyForm({ ...ctx, cardPath, task: card.task }, path, card.thread_id, messages, lines));
        else discussion.append(el('p', '当前权限或版本仅支持阅读讨论。', 'vs-muted'));
        shell.append(discussion);
      } else {
        if (!await confirmAccess()) return;
        shell.append(cardSummary(card, task, tab));
      }
    }
    if (signal.aborted) return;
    main.replaceChildren(shell);
    if (ctx.focusTab && document.activeElement === document.body) {
      shell.querySelector('nav [aria-current]')?.focus({ preventScroll: true });
    }
    requestAnimationFrame(() => {
      if (signal.aborted) return;
      window.scrollTo(0, saved.scroll || 0);
      window.addEventListener('scroll', () => { saved.scroll = window.scrollY; }, { passive: true, signal });
    });
  } catch (cause) {
    if (signal.aborted) return;
    if ([401,403,404].includes(cause?.status) && !await confirmAccess()) return;
    if (cause?.status === 401) return fallback('当前无法核实任务访问权限，请返回项目页。');
    if (cause?.status === 403) return fallback('当前项目未开放任务卡视图，请返回项目页。');
    fallback(cause?.status === 404 ? '无权查看或任务不可用。' : readFailure(cause, '任务'));
  }
}

export function mount(root, options = {}) {
  const transport = options.request || requestJSON;
  const lifecycle = new AbortController();
  const key = `vessel-pod-${++mountCount}`;
  root.classList.add('vessel-pod');
  const stylesheet = el('link');
  stylesheet.rel = 'stylesheet';
  stylesheet.href = new URL('../vessel.css', import.meta.url).href;
  const incStyle = el('style', podIncStyles);
  const statusHost = options.statusHost instanceof Element ? options.statusHost : null;
  const header = el('header', null, 'vs-header');
  const brand = el('span', '项目舱', 'vs-brand');
  const connection = status('正在连接项目目录');
  connection.className = 'vs-connection';
  connection.setAttribute('aria-live', 'polite');
  if (statusHost) statusHost.replaceChildren(connection);
  else header.append(brand, connection);
  const layout = el('div', null, 'vs-layout');
  const rail = el('aside', null, 'vs-rail');
  const picker = el('select');
  picker.setAttribute('aria-label', '切换项目');
  picker.disabled = true;
  const projects = el('nav', null, 'vs-projects');
  projects.setAttribute('aria-label', '共享项目');
  rail.append(el('h2', '共享项目'), picker, projects);
  const main = el('section', null, 'vs-main');
  main.append(podState('正在加载项目目录。', { loading: true }));
  layout.append(rail, main);
  root.replaceChildren(...(statusHost ? [stylesheet, incStyle, layout] : [stylesheet, incStyle, header, layout]));
  let controller, disposeChat, disposeWeekly, disposePlugins, catalog = [], totals, unassigned = [], memberId, tabIndex = 0, catalogReady = false;
  const entries = new Map();
  const draftsByProject = new Map();
  const phonePages = new Map(), phoneDrafts = new Map();
  let phoneMember, replySupported;
  function clearMobile() {
    phonePages.clear();
    phoneDrafts.clear();
  }
  function openPhone(ctx, route) {
    const { signal, project, request } = ctx;
    const access = catalog.find(row => row.project_id === project)?.access;
    const member = phoneMember;
    const canReply = !ctx.readOnly && replySupported && ['handback','merge','owner'].includes(access);
    const pageKey = JSON.stringify([member, project, route.work, route.tab]);
    const saved = phonePages.get(pageKey) || {};
    phonePages.set(pageKey, saved);
    function denied(offline = false) {
      if (signal.aborted) return;
      controller.abort();
      catalogReady = false;
      if (!offline) {
        catalog = [];
        memberId = phoneMember = undefined;
        draftsByProject.clear();
        clearMobile();
      }
      entries.clear();
      picker.replaceChildren();
      picker.disabled = true;
      projects.replaceChildren();
      options.onCatalog?.({ owner: false, projects: [] });
      connection.textContent = '待核实授权';
      delete connection.dataset.online;
      main.replaceChildren(podState(offline ? '暂时无法核实授权，恢复连接后可继续。' : '账号或项目授权需要重新核实。', { retry: initialize }));
    }
    async function confirmAccess() {
      if (signal.aborted) return false;
      try {
        const current = await request(api);
        if (signal.aborted) return false;
        const grants = new Map(items(current?.projects).map(row => [row.project_id, row.access]));
        if (current?.ok === true && current.member_id === member && grants.size === catalog.length &&
            catalog.every(row => grants.get(row.project_id) === row.access) && Object.hasOwn(levels, access) &&
            (current.can_reply_as_member === true) === replySupported) return true;
      } catch (cause) {
        denied(![401,403].includes(cause?.status));
        return false;
      }
      denied();
      return false;
    }
    if (validId(member)) {
      const resume = async () => {
        if (await confirmAccess() && !signal.aborted && !document.hidden) layout.style.visibility = '';
      };
      const hide = () => { layout.style.visibility = 'hidden'; };
      document.addEventListener('visibilitychange', () => { if (document.hidden) hide(); else void resume(); }, { signal });
      window.addEventListener('pagehide', hide, { signal });
      window.addEventListener('pageshow', event => { if (event.persisted) void resume(); }, { signal });
      window.addEventListener('focus', resume, { signal });
      let checking = false;
      const timer = setInterval(async () => {
        if (document.hidden || checking) return;
        checking = true;
        await confirmAccess();
        checking = false;
      }, 15000);
      signal.addEventListener('abort', () => { clearInterval(timer); layout.style.visibility = ''; }, { once: true });
    }
    void mountPhone(main, { ...ctx, route, member, saved, access, canReply, drafts: phoneDrafts, confirmAccess, denied, retry: navigate });
  }

  let activeProject, activate, expired = false;

  function signIn() {
    const project = projectFromHash(location.hash) || activeProject;
    // 只保留核验过格式的项目与页签，手机链接还保留原工作号。
    const route = phoneRoute(location.hash);
    let hash = '';
    if (validId(project) && !ORIGIN_PRIVATE_REF.test(project) && !ORIGIN_CREDENTIAL.test(project)) {
      hash = route?.valid ? phoneHash(project, route.work, route.tab) : podHash(project, tabFromHash(location.hash));
    }
    history.replaceState(null, '', '/pod' + hash);
    location.reload();
  }

  function onUnauthorized() {
    if (expired || lifecycle.signal.aborted) return;
    expired = true;
    connection.textContent = '登录已过期';
    connection.dataset.online = 'false';
    controller?.abort();
    disposeChat?.();
    disposeWeekly?.();
    disposePlugins?.();
    disposeChat = disposeWeekly = disposePlugins = undefined;
    clearMobile();
    draftsByProject.clear();
    options.onCatalog?.({ owner:false, projects:[] });
    layout.hidden = true;
    layout.replaceChildren();
    const prompt = podState(failed({status:401}));
    const login = button('重新登录', signIn);
    prompt.append(login);
    layout.before(prompt);
    login.focus();
  }

  async function request(path, args, verifyLogin = true) {
    if (expired) throw Object.assign(new Error('HTTP 401'), { status:401 });
    try { return await transport(path, args); }
    catch (cause) {
      if (verifyLogin && cause?.status === 401 && !args?.signal?.aborted) onUnauthorized();
      throw cause;
    }
  }

  window.addEventListener('beforeunload', (event) => {
    if (!disposeWeekly?.hasDraft() && ![...draftsByProject.values()].some(d => d.drafts.size)) return;
    event.preventDefault();
    event.returnValue = true;
  }, { signal:lifecycle.signal });

  function navigate() {
    if (!catalogReady || expired) return;
    const route = phoneRoute(location.hash);
    const hasProject = location.hash.startsWith(prefix) && new URLSearchParams(location.hash.slice(prefix.length)).has('project');
    const project = route ? route.project : hasProject ? projectFromHash(location.hash) : catalog[0]?.project_id;
    const index = tabFromHash(location.hash);
    // 只在桌面项目舱内复用面板。手机工作号链接必须重新核实原卡。
    if (!route && activate && project === activeProject) {
      if (index !== tabIndex) activate(index);
      return;
    }
    if (disposeWeekly?.hasDraft() && !window.confirm('周报还没保存。放弃修改并离开？')) {
      history.replaceState(history.state, '', podHash(activeProject, tabIndex));
      picker.value = activeProject;
      return;
    }
    main.toggleAttribute('data-phone', !!route);
    activate = undefined;
    activeProject = project;
    disposeChat?.();
    disposeChat = undefined;
    disposeWeekly?.();
    disposeWeekly = undefined;
    disposePlugins?.();
    disposePlugins = undefined;
    controller?.abort();
    controller = new AbortController();
    const signal = controller.signal;
    picker.value = project || '';
    for (const [name, link] of entries) {
      link.href = route ? phoneHash(name) : podHash(name, index);
      if (name === project) link.setAttribute('aria-current', 'page');
      else link.removeAttribute('aria-current');
    }
    if (route && !route.valid && !entries.has(project)) {
      main.replaceChildren(podState('任务链接无效，请切换到已授权项目。'));
      return;
    }
    if (!entries.has(project)) {
      main.replaceChildren(podState(project ? '没有这个项目的授权。请切换到已授权项目。'
        : '暂无已授权项目。请联系舰艇管理员授权。', { retry: initialize }));
      return;
    }
    const ctx = { project, signal, memberId, onUnauthorized, readOnly: options.readOnly === true,
      focusTab: !!route?.work && !!main.querySelector('.vs-phone nav a:focus-visible'),
      // 手机子接口的 401 由 confirmAccess 再查目录。只有目录明确过期才退出登录。
      request: (path, args = {}) => request(path, { ...args, signal: args.signal || signal }, !route || path === api) };
    main.replaceChildren(podState('正在加载当前项目。', { loading: true }));
    if (route) return openPhone(ctx, route);
    void load(project, { request, signal }).then((data) => {
      if (signal.aborted) return;
      if (data.project?.project_id !== project) throw new Error('Unexpected project');
      if (data.member_id && memberId && data.member_id !== memberId) return onUnauthorized();
      const title = data.project.title || data.project.name || entries.get(project).textContent;
      const name = el('h1', title);
      const level = el('span', levelLabel(data.project.access), 'vs-pill');
      const hero = el('div', null, 'vs-heading');
      hero.append(name, level);
      const nav = el('div', null, 'vs-tabs');
      nav.setAttribute('role', 'tablist');
      nav.setAttribute('aria-label', '项目舱板块');
      const canWrite = !ctx.readOnly && Object.hasOwn(levels, data.project.access) && data.project.access !== 'ro';
      function selectTab(index) {
        if (expired || signal.aborted) return;
        location.hash = podHash(project, index);
        show(index);
      }
      let refreshActivity;
      const renderers = [
        (panel) => {
          const mounted = overview(data, totals, unassigned, ctx, (index, workId) => {
            selectTab(index);
            if (workId) disposeChat?.focusCard(workId);
            else tabs[index].focus();
          }, canWrite);
          refreshActivity = mounted.refreshActivity;
          disposeWeekly = mounted.dispose;
          panel.append(mounted.node);
        },
        (panel) => panel.append(branches(data, ctx, canWrite)),
        (panel) => { const grid = el('div', null, 'vs-grid'); grid.append(sharedFiles(ctx), cleanup(ctx, canWrite)); panel.append(grid); },
        (panel) => {
          const chat = el('div');
          panel.append(chat);
          const draftState = (canWrite ? draftsByProject.get(project) : undefined) ?? createChatDrafts();
          if (!canWrite) draftsByProject.delete(project);
          if (canWrite) draftsByProject.set(project,draftState);
          disposeChat = mountPodChat(chat, {
            projectId:project, projectTitle:title, memberId, request:ctx.request, canWrite, draftState,
            onAcceptLocally:options.onAcceptLocally, collectProof:options.collectProof, embedded:true,
          });
        },
        (panel) => panel.append(intelligence(ctx, data.archive)),
        (panel) => {
          const pluginsHost = el('div', null, 'vs-grid');
          panel.append(pluginsHost);
          const pluginGuard = createGuardConfirmDialog(ctx);
          disposePlugins = mountPodPlugins(pluginsHost, {
            project: ctx.project,
            request: ctx.request,
            guard: pluginGuard,
            signal: ctx.signal,
            canWrite,
            readOnly: ctx.readOnly,
          });
        },
      ];
      const panels = labels.map((_, i) => {
        const panel = el('div', null, 'vs-tabpanel');
        panel.id = `${key}-panel-${i}`;
        panel.setAttribute('role', 'tabpanel');
        panel.setAttribute('aria-labelledby', `${key}-tab-${i}`);
        panel.tabIndex = 0;
        return panel;
      });
      function show(index) {
        const restoreFocus = nav.contains(document.activeElement) || panels[tabIndex]?.contains(document.activeElement);
        if (index === 0 && tabIndex !== 0) void refreshActivity?.();
        // 新面板从切换的方向滑入（vessel.css 读 data-from）。
        panels[index].dataset.from = index < tabIndex ? 'left' : 'right';
        tabIndex = index;
        tabs.forEach((tab, i) => {
          tab.setAttribute('aria-selected', String(i === index));
          tab.tabIndex = i === index ? 0 : -1;
          panels[i].hidden = i !== index;
        });
        if (!panels[index].hasChildNodes()) renderers[index](panels[index]);
        disposeChat?.setVisible(index === 3);
        for (const [id, link] of entries) link.href = podHash(id, index);
        if (restoreFocus) tabs[index].focus();
      }
      const tabs = labels.map((label, i) => {
        const tab = button(label, () => selectTab(i));
        tab.id = `${key}-tab-${i}`;
        tab.setAttribute('role', 'tab');
        tab.setAttribute('aria-controls', panels[i].id);
        tab.addEventListener('keydown', (event) => {
          const index = { ArrowLeft: (i + labels.length - 1) % labels.length, ArrowRight: (i + 1) % labels.length,
            Home: 0, End: labels.length - 1 }[event.key];
          if (index === undefined) return;
          event.preventDefault();
          selectTab(index);
          tabs[index].focus();
        });
        return tab;
      });
      nav.append(...tabs);
      main.replaceChildren(hero, nav, ...panels);
      activate = show;
      show(index);
    }).catch((cause) => {
      if (!signal.aborted) main.replaceChildren(podState(readFailure(cause, '当前项目'), { retry: navigate }));
    });
  }

  async function initialize() {
    catalogReady = false;
    connection.textContent = '正在连接项目目录';
    delete connection.dataset.online;
    main.replaceChildren(podState('正在加载项目目录。', { loading: true }));
    try {
      const response = await load('', { request, signal: lifecycle.signal });
      if (lifecycle.signal.aborted) return;
      if (!Array.isArray(response?.projects)) throw new Error('Invalid project catalog');
      options.onCatalog?.(response);
      const current = items(response.projects).filter((item) => validId(item?.project_id));
      if (phoneMember !== response.member_id || catalog.length !== current.length ||
          catalog.some(row => !current.some(item => row.project_id === item.project_id && row.access === item.access))) {
        clearMobile();
        draftsByProject.clear();
      }
      catalog = current;
      totals = response.migration_totals;
      unassigned = items(response.unassigned_attachments);
      let member = response.member_id || options.memberId;
      if (!member && typeof response.owner === 'boolean' && !options.readOnly) {
        // 旧目录只有 owner 标志。当前身份不明时不提供接单操作。
        const me = await request('/api/whoami', { signal:AbortSignal.timeout(4000) }).catch(() => null);
        if (lifecycle.signal.aborted || expired) return;
        member = me?.member?.id;
      }
      if (memberId !== member) draftsByProject.clear();
      phoneMember = response.member_id;
      replySupported = response.can_reply_as_member === true;
      memberId = member;
      picker.replaceChildren();
      projects.replaceChildren();
      entries.clear();
      picker.disabled = !catalog.length;
      for (const item of catalog) {
        const title = item.title || item.name || item.project_id;
        const link = el('a', title);
        link.title = title;
        link.href = prefix + new URLSearchParams({ project: item.project_id });
        picker.add(new Option(title, item.project_id));
        projects.append(link);
        entries.set(item.project_id, link);
      }
      connection.textContent = `已连接 · ${catalog.length} 个项目`;
      connection.dataset.online = 'true';
      catalogReady = true;
      navigate();
    } catch (cause) {
      if (lifecycle.signal.aborted || expired) return;
      connection.textContent = navigator.onLine ? '连接失败' : '离线';
      connection.dataset.online = 'false';
      main.replaceChildren(podState(readFailure(cause, '项目目录'), { retry: initialize }));
    }
  }
  picker.onchange = () => {
    location.hash = phoneRoute(location.hash) ? phoneHash(picker.value) : podHash(picker.value, tabIndex);
  };
  window.addEventListener('hashchange', navigate, { signal: lifecycle.signal });
  void initialize();
  return () => { controller?.abort(); lifecycle.abort(); disposeChat?.(); disposeWeekly?.(); disposePlugins?.(); draftsByProject.clear(); clearMobile(); statusHost?.replaceChildren(); root.replaceChildren(); root.classList.remove('vessel-pod'); };
}

export const mountPodShell = mount;
export default { id, load, mount };
