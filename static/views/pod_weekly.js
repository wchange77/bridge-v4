// 舰艇项目舱「周报与记录」组件（C 档周报读写 + 历史周报/工作流投影 + 每周汇总 + 50 MiB 白名单附件上传）。
// 铁律：只使用 document.createElement / textContent，严禁任何 HTML 字符串拼装或动态代码执行。

export const WEEKLY_ATTACHMENT_MAX_BYTES = 50 * 1024 * 1024;
export const WEEKLY_MAX_ATTACHMENTS = 20;
export const WEEKLY_ALLOWED_EXTENSIONS = Object.freeze([
  'png', 'jpg', 'jpeg', 'webp', 'gif',
  'mp4', 'webm', 'mov',
  'pdf', 'md', 'txt', 'csv', 'json', 'log',
  'zip', 'xlsx', 'docx', 'pptx',
]);

const ALLOWED_EXT_SET = new Set(WEEKLY_ALLOWED_EXTENSIONS);
const DANGEROUS_INNER_EXT_SET = new Set([
  'svg', 'html', 'htm', 'xhtml', 'js', 'mjs', 'cjs',
  'sh', 'bash', 'zsh', 'exe', 'bat', 'cmd', 'ps1',
  'dll', 'so', 'dylib', 'env', 'key', 'pem', 'p12', 'pfx',
  'kdbx', 'php', 'jsp', 'asp', 'aspx', 'cgi', 'jar', 'msi',
  'vbs', 'hta', 'scr', 'com', 'pif', 'reg',
]);
const SENSITIVE_FILENAMES = new Set(['oauth_creds.json', 'credentials.json', 'auth.json']);
const VALID_PROJECT_RE = /^[a-z0-9][a-z0-9._-]{0,79}$/i;
const ISO_WEEK_PERIOD_RE = /^(\d{4})-W(\d{2})$/;
const ISO_DATE_PERIOD_RE = /^(\d{4})-(\d{2})-(\d{2})$/;
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
const UTF8_ENCODER = new TextEncoder();
const NUMBER_FMT = new Intl.NumberFormat('zh-CN');

const SOURCE_META = {
  manual: { label: '手写周报', tone: 'info' },
  auto: { label: '自动汇总', tone: 'ok' },
  legacy_report: { label: '历史周报', tone: '' },
  legacy_entry: { label: '历史记录', tone: '' },
};

/** 计算给定日期（默认本机当天）的 ISO 8601 周年字符串 `YYYY-Www`。 */
export function isoWeekOf(input) {
  let d;
  if (input === undefined || input === null) {
    const now = new Date();
    d = new Date(Date.UTC(now.getFullYear(), now.getMonth(), now.getDate()));
  } else if (typeof input === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(input.trim())) {
    const [y, m, day] = input.trim().split('-').map(Number);
    d = new Date(Date.UTC(y, m - 1, day));
    if (d.getUTCFullYear() !== y || d.getUTCMonth() !== m - 1 || d.getUTCDate() !== day) return '';
  } else {
    const raw = input instanceof Date ? input : new Date(input);
    if (Number.isNaN(raw.getTime())) return '';
    d = new Date(Date.UTC(raw.getUTCFullYear(), raw.getUTCMonth(), raw.getUTCDate()));
  }
  if (Number.isNaN(d.getTime())) return '';
  const dayNum = d.getUTCDay() || 7;
  d.setUTCDate(d.getUTCDate() + 4 - dayNum);
  const yearStart = new Date(Date.UTC(d.getUTCFullYear(), 0, 1));
  const weekNo = Math.ceil((((d - yearStart) / 86400000) + 1) / 7);
  return `${d.getUTCFullYear()}-W${String(weekNo).padStart(2, '0')}`;
}

/** 校验周报周期格式（真实 ISO 周年 `YYYY-Www` 或真实日历日期 `YYYY-MM-DD`，年份 >= 1970）。 */
export function isValidWeeklyPeriod(period) {
  if (typeof period !== 'string') return false;
  const text = period.trim();
  const weekMatch = ISO_WEEK_PERIOD_RE.exec(text);
  if (weekMatch) {
    const year = Number(weekMatch[1]);
    const week = Number(weekMatch[2]);
    if (year < 1970 || year > 9999 || week < 1 || week > 53) return false;
    const maxWeeks = isoWeekOf(new Date(Date.UTC(year, 11, 28))).endsWith('-W53') ? 53 : 52;
    return week <= maxWeeks;
  }
  const dateMatch = ISO_DATE_PERIOD_RE.exec(text);
  if (dateMatch) {
    const year = Number(dateMatch[1]);
    const month = Number(dateMatch[2]);
    const day = Number(dateMatch[3]);
    if (year < 1970 || year > 9999 || month < 1 || month > 12 || day < 1 || day > 31) return false;
    const date = new Date(Date.UTC(year, month - 1, day));
    return date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day;
  }
  return false;
}

/** 校验周报附件文件名是否安全且命中白名单扩展名（按 UTF-8 <= 120 字节，与内核 `allowed_weekly_filename` 对齐）。 */
export function isAllowedAttachmentName(name) {
  if (typeof name !== 'string') return false;
  if (!name.length || name !== name.trim()) return false;
  const byteLen = UTF8_ENCODER.encode(name).length;
  if (byteLen === 0 || byteLen > 120) return false;
  if (CONTROL_CHAR_RE.test(name)) return false;
  if (name.includes('/') || name.includes('\\') || name.includes('..')) return false;
  if (name.startsWith('.') || name.endsWith('.')) return false;
  if (SENSITIVE_FILENAMES.has(name.toLowerCase())) return false;
  const parts = name.split('.');
  if (parts.length < 2) return false;
  if (!parts[0].trim().length || !name.slice(0, name.lastIndexOf('.')).trim().length) return false;
  const ext = parts[parts.length - 1].toLowerCase();
  if (!ALLOWED_EXT_SET.has(ext)) return false;
  for (let i = 1; i < parts.length - 1; i += 1) {
    const seg = parts[i].trim().toLowerCase();
    if (!seg.length || DANGEROUS_INNER_EXT_SET.has(seg)) return false;
  }
  return true;
}

/** 按来源、周期、关键词纯函数筛选周报条目，不修改原数组。 */
export function filterWeeklyItems(list, { query = '', source = 'all', period = '' } = {}) {
  const rows = Array.isArray(list) ? list : [];
  const q = typeof query === 'string' ? query.trim().toLowerCase() : '';
  const src = typeof source === 'string' ? source.trim() : 'all';
  const per = typeof period === 'string' ? period.trim().toLowerCase() : '';
  return rows.filter((item) => {
    if (!item || typeof item !== 'object') return false;
    if (src && src !== 'all') {
      if (src === 'legacy') {
        if (item.source !== 'legacy_entry' && item.source !== 'legacy_report') return false;
      } else if (item.source !== src) {
        return false;
      }
    }
    if (per) {
      const itemPeriod = String(item.period || '').toLowerCase();
      if (!itemPeriod.includes(per)) return false;
    }
    if (q) {
      const attNames = Array.isArray(item.attachments)
        ? item.attachments.map((att) => att?.name || '').join(' ')
        : '';
      const haystack = [item.title, item.body, item.author, item.period, attNames]
        .filter((part) => typeof part === 'string' && part.length)
        .join('\n')
        .toLowerCase();
      if (!haystack.includes(q)) return false;
    }
    return true;
  });
}

/** 构造受控周报附件上传 URL（信任边界前置校验 project / period / filename）。 */
export function buildWeeklyUploadUrl(project, period, filename) {
  const proj = typeof project === 'string' ? project.trim() : '';
  const per = typeof period === 'string' ? period.trim() : '';
  const name = typeof filename === 'string' ? filename : '';
  if (!VALID_PROJECT_RE.test(proj) || proj.includes('..')) {
    throw new Error('项目 ID 无效。');
  }
  if (!isValidWeeklyPeriod(per)) {
    throw new Error('周报周期格式应为 YYYY-Www 或 YYYY-MM-DD。');
  }
  if (!isAllowedAttachmentName(name)) {
    throw new Error('附件文件名无效或扩展名不在白名单内。');
  }
  return `/api/vessel/weekly/upload?${new URLSearchParams({ project: proj, period: per, filename: name })}`;
}

function safeWeeklyPath(path) {
  if (typeof path !== 'string') return false;
  if (!path.startsWith('weekly/') || path.length > 360) return false;
  if (path.includes('..') || path.includes('\\') || CONTROL_CHAR_RE.test(path)) return false;
  return true;
}

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function btn(label, onClick, className) {
  const node = el('button', label, className);
  node.type = 'button';
  node.addEventListener('click', onClick);
  return node;
}

function badge(text, tone = '') {
  const node = el('span', text, 'pod-badge');
  if (tone) node.dataset.tone = tone;
  return node;
}

function formatBytes(size) {
  if (!Number.isFinite(size) || size < 0) return '—';
  if (size < 1024) return `${NUMBER_FMT.format(size)} B`;
  const unit = Math.min(3, Math.floor(Math.log(size) / Math.log(1024)));
  return `${(size / (1024 ** unit)).toFixed(unit === 1 ? 0 : 1)} ${['B', 'KiB', 'MiB', 'GiB'][unit]}`;
}

function formatTs(ts) {
  if (!Number.isFinite(ts) || ts <= 0) return '';
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) return '';
  const pad = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function makeRequestId() {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `wk-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function describeError(cause, fallbackMsg = '操作失败，请稍后重试。', { notFoundMsg } = {}) {
  const detail = cause?.data?.detail || cause?.data?.error;
  if (cause?.status === 401) return '登录状态已过期，请重新登录。';
  if (cause?.status === 403) return detail ? `无权限或被隐私/安全策略拒绝：${detail}` : '没有这项操作的授权。';
  if (cause?.status === 404) {
    if (typeof detail === 'string' && detail.includes('组件已关闭')) {
      return '周报组件已关闭，可在「组件与插件」页开启。';
    }
    if (notFoundMsg) return detail ? `${notFoundMsg}（${detail}）` : notFoundMsg;
    return '周报组件已关闭，可在「组件与插件」页开启。';
  }
  if (cause?.status === 409) return detail ? `存在冲突：${detail}` : '状态已变化，请刷新后重试。';
  if (cause?.status === 413) return '附件超过 50 MiB 大小限制。';
  if (cause?.status === 400 || cause?.status === 422) return detail ? `提交参数有误：${detail}` : '提交内容不符合格式要求。';
  return detail || fallbackMsg;
}

async function defaultUploadFile(url, file, signal) {
  const response = await fetch(url, {
    method: 'POST',
    headers: { 'X-Bridge': '1' },
    body: file,
    credentials: 'same-origin',
    redirect: 'error',
    cache: 'no-store',
    signal,
  });
  let data = null;
  try { data = await response.json(); } catch {}
  if (!response.ok) {
    throw Object.assign(new Error(`HTTP ${response.status}`), { status: response.status, data });
  }
  return data;
}

function makeLabel(text, control) {
  const lbl = el('label', text);
  lbl.append(control);
  return lbl;
}

/**
 * 挂载「周报与记录」到指定 `<section class="vs-card">` 容器。
 * 保持 `pod_smoke.mjs` 兼容性：容器标题固定为 `周报与记录`，且容器内仅周报条目使用 `<details>` 元素。
 */
export function mountPodWeekly(container, options = {}) {
  const project = String(options.project || '');
  const request = options.request;
  const guard = options.guard;
  const requestWithConfirm = typeof guard?.requestWithConfirm === 'function'
    ? guard.requestWithConfirm
    : (path, args) => request(path, args);
  const signal = options.signal;
  const shellCanWrite = options.canWrite === true;
  const readOnly = options.readOnly === true;
  const fallbackReports = Array.isArray(options.fallbackReports) ? options.fallbackReports : [];
  const onOpenPlugins = typeof options.onOpenPlugins === 'function' ? options.onOpenPlugins : null;
  const uploadFile = typeof options.uploadFile === 'function' ? options.uploadFile : defaultUploadFile;

  const basePath = `/v1/projects/${encodeURIComponent(project)}/weekly`;

  let liveItems = [];
  let workflows = [];
  let liveCanWrite = shellCanWrite;
  let componentDisabled = false;
  let usingFallback = readOnly;
  let viewMode = 'weekly'; // 'weekly' | 'workflows'
  let editingId = null;
  let editingSource = null;
  let composerSession = 0;
  let draftRequestId = makeRequestId();
  let draftAttachments = [];
  let ticket = 0;

  // 顶部标题与操作栏
  const head = el('div', null, 'pod-subhead');
  const titleNode = el('h2', '周报与记录');
  const headActions = el('div', null, 'vs-toolbar');

  const composeToggleBtn = btn('写周报', () => {
    if (!composerForm.hidden && editingId === null) {
      closeComposer();
      return;
    }
    openComposer(null);
  }, 'vs-gold');
  composeToggleBtn.setAttribute('aria-expanded', 'false');

  const rollupThisBtn = btn('生成本周汇总', () => { void runRollup(false); });
  const rollupLastBtn = btn('汇总上周', () => { void runRollup(true); });
  const refreshBtn = btn('刷新', () => { void loadWeekly(); });

  headActions.append(composeToggleBtn, rollupThisBtn, rollupLastBtn, refreshBtn);
  head.append(titleNode, headActions);

  // 模式切换（仅在存在历史工作流时展示，避免在「周报与记录」内引入多余 <details>）
  const modeBar = el('div', null, 'vs-toolbar vs-intel-tabs');
  const modeWeeklyBtn = btn('周报列表', () => { viewMode = 'weekly'; renderContent(); });
  const modeWorkflowBtn = btn('历史工作流', () => { viewMode = 'workflows'; renderContent(); });
  modeBar.append(modeWeeklyBtn, modeWorkflowBtn);
  modeBar.hidden = true;

  // 状态提示行
  const feedback = el('p', '', 'vs-muted');
  feedback.setAttribute('role', 'status');
  feedback.hidden = true;

  // 编写 / 编辑表单（使用受控隐藏，不使用 <details> 以免干扰 pod_smoke.mjs 对 <details> 数量的断言）
  const composerForm = el('form', null, 'pod-form-stack');
  composerForm.hidden = true;
  const composerHeading = el('h3', '写周报');
  let dirty = false;
  composerForm.addEventListener('input', () => { dirty = true; });

  const periodInput = el('input');
  periodInput.name = 'period';
  periodInput.required = true;
  periodInput.maxLength = 16;
  periodInput.placeholder = '例如 2026-W49 或 2026-12-05';
  periodInput.value = isoWeekOf();

  const titleInput = el('input');
  titleInput.name = 'title';
  titleInput.required = true;
  titleInput.maxLength = 160;
  titleInput.placeholder = '一句话概括本周主要进展';

  const bodyInput = el('textarea');
  bodyInput.name = 'body';
  bodyInput.required = true;
  bodyInput.placeholder = '填写本周进展、交付物、风险与下周计划（纯文本 / Markdown）';

  const fileInput = el('input');
  fileInput.type = 'file';
  fileInput.accept = WEEKLY_ALLOWED_EXTENSIONS.map((ext) => `.${ext}`).join(',');

  const uploadBtn = btn('上传附件', () => { void handleUpload(); });
  const uploadRow = el('div', null, 'vs-toolbar');
  uploadRow.append(makeLabel('选择周报附件（最多 20 个）', fileInput), uploadBtn);
  const uploadHint = el(
    'p',
    '单文件上限 50 MiB，仅允许图片/音视频/PDF/文档/压缩包等白名单格式（不含 HTML/SVG/脚本）。',
    'vs-muted',
  );
  const attachmentChips = el('div', null, 'pod-chip-list');

  const formSubmitBtn = el('button', '发布周报', 'vs-gold');
  formSubmitBtn.type = 'submit';
  const formCancelBtn = btn('取消', () => closeComposer());
  const formButtons = el('div', null, 'vs-toolbar');
  formButtons.append(formSubmitBtn, formCancelBtn);

  const metaGrid = el('div', null, 'pod-form-grid');
  metaGrid.append(makeLabel('周期（YYYY-Www / YYYY-MM-DD）', periodInput), makeLabel('标题', titleInput));
  composerForm.append(
    composerHeading,
    metaGrid,
    makeLabel('周报正文', bodyInput),
    uploadRow,
    uploadHint,
    attachmentChips,
    formButtons,
  );

  // 筛选工具条（周报列表视图）
  const filterBar = el('div', null, 'vs-toolbar');
  const sourceSelect = el('select');
  sourceSelect.setAttribute('aria-label', '按周报来源筛选');
  for (const [val, label] of [
    ['all', '全部来源'],
    ['manual', '手写周报'],
    ['auto', '自动汇总'],
    ['legacy', '历史归档'],
    ['legacy_report', '历史周报'],
    ['legacy_entry', '历史记录'],
  ]) {
    sourceSelect.append(new Option(label, val));
  }
  const searchInput = el('input');
  searchInput.type = 'search';
  searchInput.placeholder = '搜索标题、作者、周期或正文…';
  searchInput.setAttribute('aria-label', '筛选周报内容');
  searchInput.maxLength = 120;
  const countMeta = el('span', '', 'vs-muted');
  filterBar.append(sourceSelect, searchInput, countMeta);
  filterBar.hidden = true;

  // 工作流筛选工具条
  const wfFilterBar = el('div', null, 'vs-toolbar');
  const wfCatSelect = el('select');
  wfCatSelect.setAttribute('aria-label', '按分类筛选历史工作流');
  const wfSearchInput = el('input');
  wfSearchInput.type = 'search';
  wfSearchInput.placeholder = '搜索工作流标题、标签或正文…';
  wfSearchInput.setAttribute('aria-label', '筛选历史工作流');
  wfSearchInput.maxLength = 120;
  wfFilterBar.append(wfCatSelect, wfSearchInput);
  wfFilterBar.hidden = true;

  const contentHost = el('div');

  function setStatus(text, loading = false) {
    feedback.textContent = text;
    feedback.hidden = !text;
    feedback.setAttribute('aria-busy', String(loading));
  }

  function canModify() {
    return !readOnly && shellCanWrite && liveCanWrite && !componentDisabled && !usingFallback;
  }

  function renderAttachmentChips() {
    attachmentChips.replaceChildren();
    draftAttachments.forEach((att, idx) => {
      const chip = el('span', null, 'pod-chip');
      chip.append(
        el('span', att.name),
        el('code', formatBytes(att.size)),
        btn('移除', () => {
          dirty = true;
          draftAttachments.splice(idx, 1);
          renderAttachmentChips();
        }),
      );
      attachmentChips.append(chip);
    });
  }

  function openComposer(item) {
    if (!canModify()) return;
    dirty = false;
    composerSession += 1;
    editingId = item ? item.id : null;
    editingSource = item ? item.source : null;
    draftRequestId = makeRequestId();
    composerHeading.textContent = item ? `编辑周报（${item.id}）` : '写周报';
    formSubmitBtn.textContent = item ? '保存修改' : '发布周报';
    periodInput.value = item?.period || isoWeekOf();
    periodInput.disabled = editingSource === 'auto';
    titleInput.value = item?.title || '';
    bodyInput.value = item?.body || '';
    draftAttachments = Array.isArray(item?.attachments)
      ? item.attachments.map((att) => ({ path: att.path, name: att.name, size: att.size }))
      : [];
    fileInput.value = '';
    renderAttachmentChips();
    composerForm.hidden = false;
    composeToggleBtn.setAttribute('aria-expanded', 'true');
    titleInput.focus();
  }

  function closeComposer() {
    composerSession += 1;
    editingId = null;
    editingSource = null;
    periodInput.disabled = false;
    composerForm.hidden = true;
    composeToggleBtn.setAttribute('aria-expanded', 'false');
    draftAttachments = [];
    renderAttachmentChips();
    fileInput.value = '';
  }

  async function handleUpload() {
    if (!canModify() || composerForm.hidden || uploadBtn.disabled) return;
    const file = fileInput.files?.[0];
    if (!file) {
      setStatus('请先选择一个本地文件。');
      return;
    }
    if (!isAllowedAttachmentName(file.name)) {
      setStatus('不支持的文件名或扩展名：须 <= 120 UTF-8 字节且为白名单格式，禁止前导点、双危险扩展名与敏感文件名。');
      return;
    }
    if (!Number.isFinite(file.size) || file.size <= 0) {
      setStatus('不能上传空文件（0 字节）。');
      return;
    }
    if (file.size > WEEKLY_ATTACHMENT_MAX_BYTES) {
      setStatus(`附件 ${file.name} 超过 50 MiB 上限（当前 ${formatBytes(file.size)}）。`);
      return;
    }
    if (draftAttachments.length >= WEEKLY_MAX_ATTACHMENTS) {
      setStatus(`单篇周报最多附带 ${WEEKLY_MAX_ATTACHMENTS} 个附件。`);
      return;
    }
    const period = periodInput.value.trim() || isoWeekOf();
    let url;
    try {
      url = buildWeeklyUploadUrl(project, period, file.name);
    } catch (err) {
      setStatus(err.message);
      return;
    }
    const sessionAtStart = composerSession;
    uploadBtn.disabled = true;
    setStatus(`正在上传 ${file.name}…`, true);
    try {
      const uploaded = await uploadFile(url, file, signal);
      if (signal?.aborted || composerForm.hidden || sessionAtStart !== composerSession) return;
      draftAttachments.push({
        path: String(uploaded.path || ''),
        name: String(uploaded.name || file.name),
        size: Number.isFinite(uploaded.size) ? uploaded.size : file.size,
      });
      fileInput.value = '';
      renderAttachmentChips();
      setStatus(`已上传附件 ${uploaded.name || file.name}（${formatBytes(uploaded.size ?? file.size)}）。`);
    } catch (cause) {
      if (!signal?.aborted && !composerForm.hidden && sessionAtStart === composerSession) {
        if (cause?.status === 401) options.onUnauthorized?.();
        setStatus(describeError(cause, '上传附件失败，请重试。', { notFoundMsg: '周报组件已关闭或上传目标不可用' }));
      }
    } finally {
      uploadBtn.disabled = false;
    }
  }

  composerForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    if (!canModify() || formSubmitBtn.disabled) return;
    const period = periodInput.value.trim();
    const title = titleInput.value.trim();
    const body = bodyInput.value.trim();
    if (editingSource !== 'auto' && !isValidWeeklyPeriod(period)) {
      setStatus('周期格式应为有效 ISO 周 YYYY-Www（如 2026-W49）或有效日期 YYYY-MM-DD。');
      return;
    }
    if (!title || title.length > 160 || CONTROL_CHAR_RE.test(title)) {
      setStatus('标题须为 1–160 字且不含控制字符。');
      return;
    }
    if (!body) {
      setStatus('请填写周报正文。');
      return;
    }
    const cleanAttachments = draftAttachments.map((att) => ({
      path: att.path,
      name: att.name,
      size: att.size,
    }));
    const isEdit = Boolean(editingId);
    const targetId = editingId;
    const isAutoEdit = editingSource === 'auto';
    formSubmitBtn.disabled = true;
    setStatus(isEdit ? '正在保存周报修改…' : '正在提交周报…', true);
    try {
      if (isEdit) {
        const patchBody = isAutoEdit
          ? { title, body, attachments: cleanAttachments }
          : { period, title, body, attachments: cleanAttachments };
        await requestWithConfirm(`${basePath}/${encodeURIComponent(targetId)}`, {
          method: 'PATCH',
          body: patchBody,
        });
      } else {
        await requestWithConfirm(basePath, {
          method: 'POST',
          body: { period, title, body, attachments: cleanAttachments, request_id: draftRequestId },
        });
      }
      if (signal?.aborted) return;
      closeComposer();
      draftRequestId = makeRequestId();
      setStatus(isEdit ? '周报已更新。' : '周报已发布。');
      await loadWeekly(true);
    } catch (cause) {
      if (!signal?.aborted) {
        setStatus(cause?.cancelled
          ? '已取消提交周报。'
          : describeError(cause, '保存周报失败，请重试。', {
            notFoundMsg: isEdit ? '该周报不存在或周报组件已关闭' : '周报组件已关闭或项目不可用',
          }));
      }
    } finally {
      formSubmitBtn.disabled = false;
    }
  });

  async function runRollup(lastWeek) {
    if (!canModify() || rollupThisBtn.disabled) return;
    rollupThisBtn.disabled = true;
    rollupLastBtn.disabled = true;
    setStatus(lastWeek ? '正在汇总上周项目动态…' : '正在汇总本周项目动态…', true);
    try {
      const body = lastWeek
        ? { last_week: true, post_chat: true }
        : { period: isoWeekOf(), post_chat: true };
      const res = await requestWithConfirm(`${basePath}/rollup`, { method: 'POST', body });
      if (signal?.aborted) return;
      if (res?.empty) {
        setStatus(`周期 ${res.period || ''} 暂无可汇总的合并卡片、每日一帖或风向记录。`);
      } else {
        setStatus(`已${res?.created ? '生成' : '刷新'} ${res?.period || ''} 自动汇总周报。`);
      }
      await loadWeekly(true);
    } catch (cause) {
      if (!signal?.aborted) {
        setStatus(cause?.cancelled
          ? '已取消生成每周汇总。'
          : describeError(cause, '生成每周汇总失败，请重试。', { notFoundMsg: '周报组件已关闭或目标项目不可用' }));
      }
    } finally {
      rollupThisBtn.disabled = false;
      rollupLastBtn.disabled = false;
    }
  }

  function renderReportItem(row, isFallback) {
    const detail = el('details');
    const summary = el('summary');
    if (isFallback && !row.source) {
      summary.textContent = row.title || row.period || '项目周报';
    } else {
      summary.append(el('span', row.title || row.period || '项目周报'));
      const meta = SOURCE_META[row.source];
      if (meta) summary.append(badge(meta.label, meta.tone));
      if (row.period) summary.append(el('code', row.period));
    }
    detail.append(summary);

    const updated = row.updated_at ? `更新于 ${formatTs(row.updated_at)}` : '';
    const metaLine = [row.period, row.author, updated].filter(Boolean).join(' · ');
    if (metaLine) detail.append(el('p', metaLine, 'vs-muted'));
    if (row.body) detail.append(el('p', row.body, 'vs-copy'));

    const atts = Array.isArray(row.attachments) ? row.attachments : [];
    if (atts.length) {
      const attWrap = el('div', null, 'pod-chip-list');
      for (const att of atts) {
        if (!att || !att.name) continue;
        const chip = el('span', null, 'pod-chip');
        if (!readOnly && safeWeeklyPath(att.path)) {
          const link = el('a', att.name);
          link.href = `/api/vessel/files?${new URLSearchParams({ project, path: att.path, download: '1' })}`;
          chip.append(link);
        } else {
          chip.append(el('span', att.name));
        }
        if (Number.isFinite(att.size)) chip.append(el('code', formatBytes(att.size)));
        attWrap.append(chip);
      }
      if (attWrap.childNodes.length) detail.append(attWrap);
    }

    if (!isFallback && canModify() && row.editable === true) {
      const actions = el('div', null, 'vs-toolbar');
      actions.append(btn('编辑周报', () => openComposer(row)));
      detail.append(actions);
    }
    return detail;
  }

  function syncWorkflowCategories() {
    const prev = wfCatSelect.value;
    const cats = [...new Set(workflows.map((w) => w?.category).filter(Boolean))].sort();
    wfCatSelect.replaceChildren(new Option('全部分类', ''));
    for (const cat of cats) wfCatSelect.append(new Option(cat, cat));
    if (cats.includes(prev)) wfCatSelect.value = prev;
  }

  function renderWorkflows() {
    const cat = wfCatSelect.value;
    const q = wfSearchInput.value.trim().toLowerCase();
    const matched = workflows.filter((wf) => {
      if (!wf || typeof wf !== 'object') return false;
      if (cat && wf.category !== cat) return false;
      if (q) {
        const hay = [wf.title, wf.category, Array.isArray(wf.tags) ? wf.tags.join(' ') : wf.tags, wf.body]
          .filter(Boolean)
          .join('\n')
          .toLowerCase();
        if (!hay.includes(q)) return false;
      }
      return true;
    });
    if (!matched.length) {
      contentHost.replaceChildren(el('p', '没有匹配的历史工作流。', 'vs-muted vs-empty'));
      return;
    }
    const listWrap = el('div', null, 'vs-grid');
    for (const wf of matched) {
      const card = el('article', null, 'pod-ann-item');
      const header = el('div', null, 'pod-subhead');
      const left = el('div', null, 'pod-badges');
      left.append(el('strong', wf.title || wf.id || '未命名工作流'));
      if (wf.category) left.append(badge(wf.category, 'info'));
      const tags = Array.isArray(wf.tags)
        ? wf.tags
        : (typeof wf.tags === 'string' && wf.tags.trim() ? wf.tags.split(/[,\s]+/).filter(Boolean) : []);
      for (const tag of tags.slice(0, 6)) left.append(badge(tag));
      const bodyPre = el('pre', wf.body || '', 'pod-pre');
      bodyPre.hidden = true;
      const toggle = btn('展开内容', () => {
        const nextOpen = bodyPre.hidden;
        bodyPre.hidden = !nextOpen;
        toggle.textContent = nextOpen ? '收起内容' : '展开内容';
        toggle.setAttribute('aria-expanded', String(nextOpen));
      });
      toggle.setAttribute('aria-expanded', 'false');
      header.append(left, toggle);
      card.append(header);
      if (wf.body) card.append(bodyPre);
      listWrap.append(card);
    }
    contentHost.replaceChildren(listWrap);
  }

  function syncToolbarVisibility() {
    headActions.hidden = readOnly;
    const writable = canModify();
    composeToggleBtn.hidden = !writable;
    rollupThisBtn.hidden = !writable;
    rollupLastBtn.hidden = !writable;
    refreshBtn.hidden = readOnly;

    const showModes = !readOnly && !componentDisabled && !usingFallback && workflows.length > 0;
    modeBar.hidden = !showModes;
    if (!showModes) viewMode = 'weekly';
    modeWeeklyBtn.textContent = `周报列表 (${liveItems.length})`;
    modeWorkflowBtn.textContent = `历史工作流 (${workflows.length})`;
    modeWeeklyBtn.setAttribute('aria-pressed', String(viewMode === 'weekly'));
    modeWorkflowBtn.setAttribute('aria-pressed', String(viewMode === 'workflows'));

    filterBar.hidden = readOnly || componentDisabled || usingFallback || viewMode !== 'weekly' || liveItems.length === 0;
    wfFilterBar.hidden = !showModes || viewMode !== 'workflows';
  }

  function renderContent() {
    syncToolbarVisibility();
    if (componentDisabled && !fallbackReports.length) {
      const emptyBox = el('div', null, 'vs-empty');
      emptyBox.append(el('p', '周报组件已关闭，可在「组件与插件」页开启。', 'vs-muted'));
      if (onOpenPlugins) {
        const jumpWrap = el('div', null, 'vs-toolbar');
        jumpWrap.append(btn('前往「组件与插件」开启', onOpenPlugins, 'vs-gold'));
        emptyBox.append(jumpWrap);
      }
      contentHost.replaceChildren(emptyBox);
      return;
    }

    if (viewMode === 'workflows') {
      renderWorkflows();
      return;
    }

    const sourceList = usingFallback ? fallbackReports : liveItems;
    const filtered = usingFallback
      ? sourceList
      : filterWeeklyItems(sourceList, { query: searchInput.value, source: sourceSelect.value });
    countMeta.textContent = filtered.length === sourceList.length
      ? `共 ${sourceList.length} 条`
      : `显示 ${filtered.length} / ${sourceList.length} 条`;

    if (!filtered.length) {
      const msg = sourceList.length ? '没有符合筛选条件的周报。' : '暂无获授权的周报。';
      contentHost.replaceChildren(el('p', msg, 'vs-muted vs-empty'));
      return;
    }
    const ul = el('ul', null, 'vs-list');
    for (const row of filtered) {
      const li = el('li');
      li.append(renderReportItem(row, usingFallback));
      ul.append(li);
    }
    contentHost.replaceChildren(ul);
  }

  async function loadWeekly(keepStatus = false) {
    if (readOnly || typeof request !== 'function') {
      usingFallback = true;
      renderContent();
      return;
    }
    const current = ++ticket;
    if (!keepStatus) setStatus('正在读取周报与历史记录…', true);
    refreshBtn.disabled = true;
    try {
      const res = await request(basePath);
      if (signal?.aborted || current !== ticket) return;
      componentDisabled = false;
      usingFallback = false;
      liveCanWrite = res?.can_write === true;
      liveItems = Array.isArray(res?.items) ? res.items : [];
      workflows = Array.isArray(res?.workflows) ? res.workflows : [];
      syncWorkflowCategories();
      if (!keepStatus) setStatus('');
      renderContent();
    } catch (cause) {
      if (signal?.aborted || current !== ticket) return;
      if (fallbackReports.length > 0) {
        componentDisabled = cause?.status === 404;
        usingFallback = true;
        setStatus('');
        renderContent();
        return;
      }
      if (cause?.status === 404) {
        componentDisabled = true;
        usingFallback = false;
        closeComposer();
        setStatus('');
        renderContent();
        return;
      }
      if (cause instanceof SyntaxError) {
        // 最小静态演练夹具对未声明路径返回空 204 时，静默展示空态。
        usingFallback = true;
        setStatus('');
        renderContent();
        return;
      }
      setStatus(describeError(cause, '暂时无法读取周报，请重试。'));
      renderContent();
    } finally {
      if (current === ticket) refreshBtn.disabled = false;
    }
  }

  sourceSelect.addEventListener('change', renderContent);
  searchInput.addEventListener('input', renderContent);
  wfCatSelect.addEventListener('change', renderContent);
  wfSearchInput.addEventListener('input', renderContent);

  const children = [head, modeBar, feedback, composerForm, filterBar, wfFilterBar, contentHost];
  if (guard?.dialog) children.push(guard.dialog);
  container.replaceChildren(...children);

  if (readOnly) {
    renderContent();
  } else {
    if (fallbackReports.length > 0) renderContent();
    void loadWeekly();
  }

  return Object.assign(() => {
    ticket += 1;
    composerSession += 1;
  }, { hasDraft: () => dirty && !composerForm.hidden });
}
