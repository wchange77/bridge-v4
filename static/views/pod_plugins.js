// 舰艇项目舱「组件与插件」页签：内置组件启停开关 + 自研常驻插件审批、看护、面板预览与子任务派发。
// 铁律：只使用 document.createElement / textContent，严禁任何 HTML 字符串拼装或动态代码执行。

export const PLUGIN_CAPABILITIES = Object.freeze([
  { id: 'ui_panel', label: '嵌入式面板 (ui_panel)' },
  { id: 'project_read', label: '项目只读 (project_read)' },
  { id: 'dispatch_subtasks', label: '派发子任务 (dispatch_subtasks)' },
  { id: 'weekly_contrib', label: '周报贡献 (weekly_contrib)' },
]);

export const RESERVED_PLUGIN_IDS = Object.freeze([
  'weekly', 'daily', 'radar', 'chat', 'knowledge', 'cards', 'core', 'pod', 'files',
]);

const CAPABILITY_LABELS = Object.fromEntries(PLUGIN_CAPABILITIES.map((c) => [c.id, c.label]));
const CAPABILITY_SET = new Set(PLUGIN_CAPABILITIES.map((c) => c.id));
const RESERVED_SET = new Set(RESERVED_PLUGIN_IDS);

const PLUGIN_ID_RE = /^[a-z][a-z0-9_-]{1,39}$/;
const VERSION_RE = /^[0-9A-Za-z][0-9A-Za-z._+-]{0,39}$/;
const SHA256_RE = /^[0-9a-f]{64}$/i;
const PROJECT_ID_RE = /^[a-z0-9][a-z0-9._-]{0,79}$/i;
const CONTROL_CHAR_RE = /[\x00-\x1f\x7f]/;
const DESC_CONTROL_CHAR_RE = /[\x00-\x09\x0b-\x1f\x7f]/;
const SENSITIVE_ENTRY_RE = /(?:^|\/)(?:\.env(?:\.[^/]+)?|\.(?:ssh|aws|gnupg|netrc)|oauth_creds\.json|credentials\.json|auth\.json|id_(?:rsa|dsa|ecdsa|ed25519)|[^/]+\.(?:key|pem|p12|pfx))$/i;

const EXT_PREVIEW_MAX_CHARS = 65_536;

const STATUS_TABLE = {
  pending:  { status: 'pending',  label: '待审批', tone: 'warn',   running: false, canApprove: true,  canReject: true,  canStart: false, canStop: false, canRevoke: true },
  approved: { status: 'approved', label: '已批准', tone: 'info',   running: false, canApprove: false, canReject: false, canStart: true,  canStop: false, canRevoke: true },
  running:  { status: 'running',  label: '运行中', tone: 'ok',     running: true,  canApprove: false, canReject: false, canStart: false, canStop: true,  canRevoke: true },
  stopped:  { status: 'stopped',  label: '已停止', tone: '',       running: false, canApprove: false, canReject: false, canStart: true,  canStop: false, canRevoke: true },
  crashed:  { status: 'crashed',  label: '已熔断', tone: 'danger', running: false, canApprove: false, canReject: false, canStart: true,  canStop: false, canRevoke: true },
  rejected: { status: 'rejected', label: '已驳回', tone: 'danger', running: false, canApprove: false, canReject: false, canStart: false, canStop: false, canRevoke: false },
  revoked:  { status: 'revoked',  label: '已撤销', tone: 'danger', running: false, canApprove: false, canReject: false, canStart: false, canStop: false, canRevoke: false },
};

/** 将插件状态映射为展示标签、语义色阶与可执行操作位。 */
export function pluginStatusMeta(status) {
  const key = typeof status === 'string' ? status.trim().toLowerCase() : '';
  if (Object.hasOwn(STATUS_TABLE, key)) return { ...STATUS_TABLE[key] };
  return {
    status: key || 'unknown',
    label: key || '未知状态',
    tone: '',
    running: false,
    canApprove: false,
    canReject: false,
    canStart: false,
    canStop: false,
    canRevoke: false,
  };
}

function normalizeStringList(raw) {
  if (Array.isArray(raw)) {
    return [...new Set(raw.map((item) => String(item ?? '').trim()).filter(Boolean))];
  }
  if (typeof raw === 'string') {
    return [...new Set(raw.split(/[\s,，]+/).map((item) => item.trim()).filter(Boolean))];
  }
  return [];
}

/** 校验并规范化插件提交草稿（与内核 `vessel/plugins.rs` 规则严格对齐）。 */
export function validatePluginDraft(draft) {
  const input = draft && typeof draft === 'object' ? draft : {};
  const errors = [];

  const id = typeof input.id === 'string' ? input.id.trim() : '';
  if (!PLUGIN_ID_RE.test(id)) {
    errors.push('插件 ID 须以小写字母开头，由 2–40 位小写字母、数字、连字符或下划线组成。');
  } else if (RESERVED_SET.has(id)) {
    errors.push(`插件 ID「${id}」与舰艇内置组件重名，请更换。`);
  }

  const name = typeof input.name === 'string' ? input.name.trim() : '';
  if (!name || [...name].length > 80 || CONTROL_CHAR_RE.test(name)) {
    errors.push('插件名称须为 1–80 字且不含控制字符。');
  }

  const version = typeof input.version === 'string' ? input.version.trim() : '';
  if (!VERSION_RE.test(version)) {
    errors.push('版本号须为 1–40 位字母数字及 . _ + -（例如 0.1.0）。');
  }

  const description = typeof input.description === 'string' ? input.description.trim() : '';
  if ([...description].length > 500 || DESC_CONTROL_CHAR_RE.test(description)) {
    errors.push('插件说明不能超过 500 字，仅允许普通文字与换行（不含其它控制字符）。');
  }

  const entrypoint = typeof input.entrypoint === 'string' ? input.entrypoint.trim() : '';
  if (
    !entrypoint
    || entrypoint.length > 160
    || entrypoint.startsWith('/')
    || entrypoint.endsWith('/')
    || entrypoint.includes('\\')
    || entrypoint.includes('//')
    || CONTROL_CHAR_RE.test(entrypoint)
    || entrypoint.split('/').some((seg) => !seg || seg === '.' || seg === '..')
    || SENSITIVE_ENTRY_RE.test(entrypoint)
  ) {
    errors.push('入口路径须为插件目录内的相对路径，禁止绝对路径、..、反斜杠或敏感文件名。');
  }

  const sha256Raw = typeof input.sha256 === 'string' ? input.sha256.trim() : '';
  if (!SHA256_RE.test(sha256Raw)) {
    errors.push('SHA-256 必须是 64 位十六进制指纹。');
  }
  const sha256 = sha256Raw.toLowerCase();

  const capabilities = normalizeStringList(input.capabilities);
  if (!capabilities.length) {
    errors.push('请至少选择一项插件能力。');
  } else {
    const unknown = capabilities.filter((cap) => !CAPABILITY_SET.has(cap));
    if (unknown.length) errors.push(`包含未授权的能力标识：${unknown.join(', ')}。`);
  }

  const projects = normalizeStringList(input.projects);
  const badProjects = projects.filter((proj) => !PROJECT_ID_RE.test(proj) || proj.includes('..'));
  if (badProjects.length) {
    errors.push(`包含无效的项目 ID：${badProjects.join(', ')}。`);
  }

  const resident = input.resident !== false;

  if (errors.length) {
    return { ok: false, errors, value: null };
  }
  return {
    ok: true,
    errors: [],
    value: { id, name, version, description, entrypoint, sha256, capabilities, projects, resident },
  };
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

function makeLabel(text, control) {
  const lbl = el('label', text);
  lbl.append(control);
  return lbl;
}

function formatTs(ts) {
  if (!Number.isFinite(ts) || ts <= 0) return '—';
  const date = new Date(ts * 1000);
  if (Number.isNaN(date.getTime())) return '—';
  const pad = (n) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`;
}

function makeRequestId() {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `pd-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function describeError(cause, fallbackMsg = '操作失败，请稍后重试。') {
  const detail = cause?.data?.detail || cause?.data?.error;
  if (cause?.status === 401) return '登录状态已过期，请重新登录。';
  if (cause?.status === 403) return detail ? `没有权限或被安全策略拦截：${detail}` : '没有这项操作的授权。';
  if (cause?.status === 404) return detail || '目标接口或插件不可用。';
  if (cause?.status === 409) return detail ? `操作冲突：${detail}` : '状态已变化，请刷新后重试。';
  if (cause?.status === 400 || cause?.status === 422) return detail ? `参数校验未通过：${detail}` : '填写的参数不符合规范。';
  return detail || fallbackMsg;
}

/** 构造插件嵌入式面板反代 URL：仅当插件获批项目非空且包含当前项目时附带 `?project=`。 */
export function buildExtPanelUrl(pluginId, project = '', allowedProjects = []) {
  const base = `/api/vessel/ext/${encodeURIComponent(String(pluginId || ''))}/`;
  const proj = typeof project === 'string' ? project.trim() : '';
  const list = Array.isArray(allowedProjects) ? allowedProjects : [];
  if (proj && list.length > 0 && list.some((item) => typeof item === 'string' && item.toLowerCase() === proj.toLowerCase())) {
    return `${base}?${new URLSearchParams({ project: proj })}`;
  }
  return base;
}

async function defaultFetchExtPanel(pluginId, signal, project = '', allowedProjects = []) {
  const url = buildExtPanelUrl(pluginId, project, allowedProjects);
  const response = await fetch(url, {
    method: 'GET',
    credentials: 'same-origin',
    redirect: 'error',
    cache: 'no-store',
    signal,
  });
  const contentType = response.headers.get('content-type') || '';
  const rawText = await response.text();
  if (!response.ok) {
    let data = null;
    try { data = JSON.parse(rawText); } catch {}
    throw Object.assign(new Error(`HTTP ${response.status}`), { status: response.status, data });
  }
  return { contentType, rawText };
}

function formatSafePanelText(contentType, rawText) {
  let output = String(rawText ?? '');
  if (contentType.toLowerCase().includes('json') || output.trimStart().startsWith('{') || output.trimStart().startsWith('[')) {
    try {
      output = JSON.stringify(JSON.parse(output), null, 2);
    } catch {
      // 保留纯文本显示
    }
  }
  if (!output.trim()) return '（插件返回了空响应）';
  if (output.length > EXT_PREVIEW_MAX_CHARS) {
    return `${output.slice(0, EXT_PREVIEW_MAX_CHARS)}\n…（内容过长，已安全截断显示）`;
  }
  return output;
}

/**
 * 挂载「组件与插件」页签内容到指定容器：
 * 1. 舰艇内置组件开关（`/api/vessel/components`）
 * 2. 自研常驻插件管理、审批、看护状态、面板安全预览与子任务派发（`/api/vessel/plugins` + `/api/vessel/ext/{id}/`）
 * 3. 插件子任务派发记录
 */
export function mountPodPlugins(container, options = {}) {
  const project = String(options.project || '');
  const request = options.request;
  const guard = options.guard;
  const requestWithConfirm = typeof guard?.requestWithConfirm === 'function'
    ? guard.requestWithConfirm
    : (path, args) => request(path, args);
  const signal = options.signal;
  const canWrite = options.canWrite === true;
  const readOnly = options.readOnly === true;
  const fetchExtPanel = typeof options.fetchExtPanel === 'function' ? options.fetchExtPanel : defaultFetchExtPanel;

  let componentsCanManage = false;
  let componentsList = [];
  let armedComponentOff = '';
  let compTicket = 0;

  let pluginsCanManage = false;
  let pluginsList = [];
  let dispatchesList = [];
  let armedRevokeId = '';
  let approvingPlugin = null;
  let pluginTicket = 0;
  const busyPluginIds = new Set();

  // ---------- 1. 内置组件开关卡片 ----------
  const compCard = el('section', null, 'vs-card');
  const compHead = el('div', null, 'pod-subhead');
  const compRefreshBtn = btn(readOnly ? '读取组件列表' : '刷新组件', () => { void loadComponents(); });
  compHead.append(el('h2', '舰艇内置组件开关'), compRefreshBtn);
  const compFeedback = el('p', readOnly ? '只读演练模式按需加载组件开关。' : '正在读取内置组件状态…', 'vs-muted');
  compFeedback.setAttribute('role', 'status');
  const compBody = el('div', null, 'vs-grid');
  compCard.append(compHead, compFeedback, compBody);

  function renderComponents() {
    compBody.replaceChildren();
    if (!componentsList.length) {
      compBody.append(el('p', '暂无可展示的内置组件信息。', 'vs-muted vs-empty'));
      return;
    }
    const ul = el('ul', null, 'vs-list');
    for (const comp of componentsList) {
      const li = el('li');
      const info = el('div');
      const badges = el('div', null, 'pod-badges');
      badges.append(
        el('strong', comp.name || comp.id),
        el('code', comp.id),
        comp.locked_off
          ? badge('配置硬关', 'danger')
          : badge(comp.enabled ? '已开启' : '已关闭', comp.enabled ? 'ok' : 'warn'),
      );
      info.append(badges);
      if (comp.description) info.append(el('p', comp.description, 'vs-muted'));
      li.append(info);

      if (comp.locked_off) {
        const lockedBtn = el('button', '已锁定关闭');
        lockedBtn.type = 'button';
        lockedBtn.disabled = true;
        li.append(lockedBtn);
      } else if (componentsCanManage && !readOnly) {
        const nextEnabled = !comp.enabled;
        const armed = !nextEnabled && armedComponentOff === comp.id;
        const toggleLabel = nextEnabled ? '开启组件' : (armed ? '确认关闭' : '关闭组件');
        const toggleBtn = btn(toggleLabel, async () => {
          if (!nextEnabled && armedComponentOff !== comp.id) {
            armedComponentOff = comp.id;
            compFeedback.textContent = `再次点击「确认关闭」将停用「${comp.name || comp.id}」组件。`;
            renderComponents();
            return;
          }
          armedComponentOff = '';
          toggleBtn.disabled = true;
          compFeedback.textContent = `正在${nextEnabled ? '开启' : '关闭'}「${comp.name || comp.id}」…`;
          compFeedback.setAttribute('aria-busy', 'true');
          try {
            const res = await request('/api/vessel/components', {
              method: 'POST',
              body: { id: comp.id, enabled: nextEnabled },
            });
            if (signal?.aborted) return;
            componentsCanManage = res?.can_manage === true;
            componentsList = Array.isArray(res?.components) ? res.components : componentsList;
            compFeedback.textContent = `已${nextEnabled ? '开启' : '关闭'}「${comp.name || comp.id}」组件。`;
            renderComponents();
          } catch (cause) {
            if (!signal?.aborted) {
              compFeedback.textContent = describeError(cause, '更新组件开关失败。');
              renderComponents();
            }
          } finally {
            compFeedback.setAttribute('aria-busy', 'false');
          }
        }, nextEnabled ? 'vs-gold' : '');
        li.append(toggleBtn);
      }
      ul.append(li);
    }
    compBody.append(ul);
    if (!componentsCanManage && !readOnly) {
      compBody.append(el('p', '当前账号为普通成员，仅舰艇管理员可启停内置组件。', 'vs-muted'));
    }
  }

  async function loadComponents() {
    if (typeof request !== 'function') return;
    const current = ++compTicket;
    compRefreshBtn.disabled = true;
    compFeedback.textContent = '正在读取内置组件状态…';
    compFeedback.setAttribute('aria-busy', 'true');
    try {
      const res = await request('/api/vessel/components');
      if (signal?.aborted || current !== compTicket) return;
      componentsCanManage = res?.can_manage === true;
      componentsList = Array.isArray(res?.components) ? res.components : [];
      armedComponentOff = '';
      compFeedback.textContent = `已加载 ${componentsList.length} 项内置组件`;
      renderComponents();
    } catch (cause) {
      if (!signal?.aborted && current === compTicket) {
        compFeedback.textContent = describeError(cause, '暂时无法读取组件开关。');
        renderComponents();
      }
    } finally {
      if (current === compTicket) {
        compRefreshBtn.disabled = false;
        compFeedback.setAttribute('aria-busy', 'false');
      }
    }
  }

  // ---------- 2. 自研常驻插件管理卡片 ----------
  const pluginCard = el('section', null, 'vs-card');
  const pluginHead = el('div', null, 'pod-subhead');
  const pluginHeadActions = el('div', null, 'vs-toolbar');

  const submitToggleBtn = btn('提交自研插件', () => {
    const nextOpen = submitForm.hidden;
    submitForm.hidden = !nextOpen;
    submitToggleBtn.setAttribute('aria-expanded', String(nextOpen));
    if (nextOpen) idInput.focus();
  }, 'vs-gold');
  submitToggleBtn.setAttribute('aria-expanded', 'false');
  submitToggleBtn.hidden = readOnly || !canWrite;

  const pluginRefreshBtn = btn(readOnly ? '读取插件列表' : '刷新插件', () => { void loadPlugins(); });
  pluginHeadActions.append(submitToggleBtn, pluginRefreshBtn);
  pluginHead.append(el('h2', '自研常驻插件'), pluginHeadActions);

  const pluginFeedback = el('p', readOnly ? '只读演练模式按需加载插件状态。' : '正在读取自研插件列表…', 'vs-muted');
  pluginFeedback.setAttribute('role', 'status');

  // 提交新插件表单
  const submitForm = el('form', null, 'pod-form-stack');
  submitForm.hidden = true;
  const idInput = el('input');
  idInput.name = 'id';
  idInput.required = true;
  idInput.maxLength = 40;
  idInput.placeholder = '例如 demo-monitor';

  const nameInput = el('input');
  nameInput.name = 'name';
  nameInput.required = true;
  nameInput.maxLength = 80;
  nameInput.placeholder = '插件显示名称';

  const versionInput = el('input');
  versionInput.name = 'version';
  versionInput.required = true;
  versionInput.maxLength = 40;
  versionInput.placeholder = '0.1.0';

  const entryInput = el('input');
  entryInput.name = 'entrypoint';
  entryInput.required = true;
  entryInput.maxLength = 160;
  entryInput.placeholder = 'bin/my-plugin（相对插件目录）';

  const shaInput = el('input');
  shaInput.name = 'sha256';
  shaInput.required = true;
  shaInput.maxLength = 64;
  shaInput.placeholder = '64 位小写十六进制 SHA-256';

  const projectsInput = el('input');
  projectsInput.name = 'projects';
  projectsInput.maxLength = 240;
  projectsInput.placeholder = '授权项目 ID，逗号分隔（默认当前项目）';
  projectsInput.value = project;

  const descInput = el('textarea');
  descInput.name = 'description';
  descInput.maxLength = 500;
  descInput.placeholder = '简述插件用途、监听协议与数据边界（支持换行，最多 500 字）';

  const capGroup = el('div', null, 'pod-check-group');
  const capInputs = new Map();
  for (const cap of PLUGIN_CAPABILITIES) {
    const check = el('input');
    check.type = 'checkbox';
    check.value = cap.id;
    check.checked = cap.id === 'ui_panel';
    capInputs.set(cap.id, check);
    const lbl = el('label', null, 'pod-inline-check');
    lbl.append(check, el('span', cap.label));
    capGroup.append(lbl);
  }

  const residentCheck = el('input');
  residentCheck.type = 'checkbox';
  residentCheck.checked = true;
  const residentLbl = el('label', null, 'pod-inline-check');
  residentLbl.append(residentCheck, el('span', '作为常驻服务运行（随舰艇拉起并由看护进程监控 /health）'));

  const submitBtn = el('button', '提交待审批', 'vs-gold');
  submitBtn.type = 'submit';
  const cancelSubmitBtn = btn('取消', () => {
    submitForm.hidden = true;
    submitToggleBtn.setAttribute('aria-expanded', 'false');
  });
  const submitActions = el('div', null, 'vs-toolbar');
  submitActions.append(submitBtn, cancelSubmitBtn);

  const formRow1 = el('div', null, 'pod-form-grid');
  formRow1.append(makeLabel('插件 ID', idInput), makeLabel('显示名称', nameInput), makeLabel('版本', versionInput));
  const formRow2 = el('div', null, 'pod-form-grid');
  formRow2.append(makeLabel('二进制相对入口路径', entryInput), makeLabel('授权项目（逗号分隔）', projectsInput));

  submitForm.append(
    el('h3', '提交插件审批单（提交后保持 pending，绝不自动启动）'),
    formRow1,
    formRow2,
    makeLabel('二进制文件 SHA-256（审批与每次重启前均重验）', shaInput),
    makeLabel('插件说明', descInput),
    el('span', '申请能力（按最小权限勾选）', 'vs-muted'),
    capGroup,
    residentLbl,
    submitActions,
  );

  submitForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    if (submitBtn.disabled) return;
    const selectedCaps = [...capInputs.entries()].filter(([, box]) => box.checked).map(([id]) => id);
    const validated = validatePluginDraft({
      id: idInput.value,
      name: nameInput.value,
      version: versionInput.value,
      description: descInput.value,
      entrypoint: entryInput.value,
      sha256: shaInput.value,
      capabilities: selectedCaps,
      projects: projectsInput.value,
      resident: residentCheck.checked,
    });
    if (!validated.ok) {
      pluginFeedback.textContent = validated.errors.join(' ');
      return;
    }
    submitBtn.disabled = true;
    pluginFeedback.textContent = `正在提交插件 ${validated.value.id}…`;
    pluginFeedback.setAttribute('aria-busy', 'true');
    try {
      await request('/api/vessel/plugins/submit', { method: 'POST', body: validated.value });
      if (signal?.aborted) return;
      submitForm.reset();
      projectsInput.value = project;
      residentCheck.checked = true;
      for (const [cid, box] of capInputs) box.checked = cid === 'ui_panel';
      submitForm.hidden = true;
      submitToggleBtn.setAttribute('aria-expanded', 'false');
      pluginFeedback.textContent = `插件「${validated.value.id}」已提交，等待管理员核对 SHA-256 审批。`;
      await loadPlugins(true);
    } catch (cause) {
      if (!signal?.aborted) pluginFeedback.textContent = describeError(cause, '提交插件失败。');
    } finally {
      submitBtn.disabled = false;
      pluginFeedback.setAttribute('aria-busy', 'false');
    }
  });

  // 管理员审批确认弹窗（核验 SHA-256 + 是否立即启动）
  const approveDialog = el('dialog');
  approveDialog.setAttribute('aria-label', '审批常驻插件');
  const approveForm = el('form');
  approveForm.method = 'dialog';
  const approveTitle = el('h3', '审批并核验 SHA-256');
  const approveInfo = el('p', '');
  const approveShaInput = el('input');
  approveShaInput.required = true;
  approveShaInput.maxLength = 64;
  approveShaInput.setAttribute('aria-label', '确认二进制 SHA-256');
  const approveShaLabel = makeLabel('确认二进制 SHA-256（须与提交值及磁盘文件三方一致）', approveShaInput);
  approveShaLabel.style.flex = '1 0 100%';
  const approveStartCheck = el('input');
  approveStartCheck.type = 'checkbox';
  approveStartCheck.checked = true;
  const approveStartLbl = el('label', null, 'pod-inline-check');
  approveStartLbl.style.flex = '1 0 100%';
  approveStartLbl.append(approveStartCheck, el('span', '审批通过后立即启动常驻进程'));
  const approveCancelBtn = el('button', '取消');
  approveCancelBtn.value = 'cancel';
  approveCancelBtn.formNoValidate = true;
  approveCancelBtn.autofocus = true;
  const approveConfirmBtn = el('button', '确认审批', 'vs-gold');
  approveConfirmBtn.value = 'approve';
  approveForm.append(approveTitle, approveInfo, approveShaLabel, approveStartLbl, approveCancelBtn, approveConfirmBtn);
  approveDialog.append(approveForm);
  signal?.addEventListener('abort', () => { if (approveDialog.open) approveDialog.close(); }, { once: true });

  approveDialog.addEventListener('close', async () => {
    const target = approvingPlugin;
    approvingPlugin = null;
    if (approveDialog.returnValue !== 'approve' || !target || signal?.aborted) return;
    const sha256 = approveShaInput.value.trim().toLowerCase();
    if (!SHA256_RE.test(sha256)) {
      pluginFeedback.textContent = '审批取消：SHA-256 必须是 64 位十六进制指纹。';
      return;
    }
    await runAdminAction(target.id, 'approve', { sha256, start_now: approveStartCheck.checked }, '审批');
  });

  function openApproveDialog(plugin) {
    if (approveDialog.open || busyPluginIds.has(plugin.id)) return;
    approvingPlugin = plugin;
    approveTitle.textContent = `审批插件：${plugin.name || plugin.id}`;
    approveInfo.textContent = `ID: ${plugin.id} · 版本 ${plugin.version} · 入口 ${plugin.entrypoint} · 能力：${(plugin.capabilities || []).join(', ') || '无'}`;
    approveShaInput.value = String(plugin.sha256 || '');
    approveStartCheck.checked = true;
    approveDialog.returnValue = '';
    approveDialog.showModal();
  }

  async function runAdminAction(pluginId, action, body, actionLabel) {
    if (!PLUGIN_ID_RE.test(pluginId) || busyPluginIds.has(pluginId)) return;
    busyPluginIds.add(pluginId);
    armedRevokeId = '';
    pluginFeedback.textContent = `正在${actionLabel}插件 ${pluginId}…`;
    pluginFeedback.setAttribute('aria-busy', 'true');
    renderPlugins();
    try {
      await request(`/api/vessel/plugins/${encodeURIComponent(pluginId)}/${action}`, {
        method: 'POST',
        body: body ?? {},
      });
      if (signal?.aborted) return;
      pluginFeedback.textContent = `已完成插件「${pluginId}」的${actionLabel}操作。`;
      await loadPlugins(true);
    } catch (cause) {
      if (!signal?.aborted) pluginFeedback.textContent = describeError(cause, `${actionLabel}插件失败。`);
    } finally {
      busyPluginIds.delete(pluginId);
      pluginFeedback.setAttribute('aria-busy', 'false');
      if (!signal?.aborted) renderPlugins();
    }
  }

  function createExtPanelBox(plugin) {
    const wrap = el('div', null, 'pod-recall-box');
    wrap.hidden = true;
    const bar = el('div', null, 'vs-toolbar');
    const panelStatus = el('p', '', 'vs-muted');
    panelStatus.setAttribute('role', 'status');
    const pre = el('pre', '', 'pod-pre');
    const allowedProjects = Array.isArray(plugin.projects) ? plugin.projects : [];
    const panelUrl = buildExtPanelUrl(plugin.id, project, allowedProjects);
    let loading = false;

    async function loadPanel() {
      if (loading || !PLUGIN_ID_RE.test(plugin.id)) return;
      loading = true;
      reloadBtn.disabled = true;
      panelStatus.textContent = '正在拉取插件面板数据…';
      panelStatus.setAttribute('aria-busy', 'true');
      try {
        const { contentType, rawText } = await fetchExtPanel(plugin.id, signal, project, allowedProjects);
        if (signal?.aborted) return;
        pre.textContent = formatSafePanelText(contentType, rawText);
        panelStatus.textContent = '已安全渲染插件只读摘要（纯文本模式，禁止执行 HTML/脚本）。';
      } catch (cause) {
        if (!signal?.aborted) {
          pre.textContent = '';
          panelStatus.textContent = describeError(cause, '暂时无法读取插件面板。');
        }
      } finally {
        loading = false;
        reloadBtn.disabled = false;
        panelStatus.setAttribute('aria-busy', 'false');
      }
    }

    const reloadBtn = btn('刷新面板', () => { void loadPanel(); });
    bar.append(el('code', panelUrl), reloadBtn);
    wrap.append(bar, panelStatus, pre);
    return { wrap, loadPanel };
  }

  function createDispatchForm(plugin) {
    const form = el('form', null, 'pod-form-stack');
    form.hidden = true;
    let dispatchReqId = makeRequestId();

    const projInput = el('input');
    projInput.required = true;
    projInput.maxLength = 80;
    const allowedProjects = Array.isArray(plugin.projects) ? plugin.projects : [];
    projInput.value = allowedProjects.includes(project) ? project : (allowedProjects[0] || project);

    const goalInput = el('input');
    goalInput.required = true;
    goalInput.maxLength = 200;
    goalInput.placeholder = '一句话说明子任务目标';

    const memberInput = el('input');
    memberInput.maxLength = 80;
    memberInput.placeholder = '接收成员 ID（留空默认自己）';

    const promptInput = el('textarea');
    promptInput.maxLength = 4000;
    promptInput.placeholder = '补充上下文或验收标准（选填）';

    const cmdInput = el('input');
    cmdInput.maxLength = 400;
    cmdInput.placeholder = '命令参数（选填，按空格分隔）';

    const dispatchStatus = el('p', '', 'vs-muted');
    dispatchStatus.setAttribute('role', 'status');
    dispatchStatus.hidden = true;

    const sendBtn = el('button', '派发子任务', 'vs-gold');
    sendBtn.type = 'submit';
    const cancelBtn = btn('收起', () => { form.hidden = true; });
    const btns = el('div', null, 'vs-toolbar');
    btns.append(sendBtn, cancelBtn);

    const topGrid = el('div', null, 'pod-form-grid');
    topGrid.append(makeLabel('目标项目', projInput), makeLabel('接收成员（选填）', memberInput));

    form.append(
      el('h3', `由插件「${plugin.id}」派发子任务`),
      topGrid,
      makeLabel('子任务目标', goalInput),
      makeLabel('补充说明（选填）', promptInput),
      makeLabel('执行命令（选填）', cmdInput),
      btns,
      dispatchStatus,
    );

    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (sendBtn.disabled || !PLUGIN_ID_RE.test(plugin.id)) return;
      const targetProject = projInput.value.trim();
      const goal = goalInput.value.trim();
      const toMember = memberInput.value.trim();
      const prompt = promptInput.value.trim();
      const command = cmdInput.value.trim() ? cmdInput.value.trim().split(/\s+/) : [];
      if (!PROJECT_ID_RE.test(targetProject) || targetProject.includes('..')) {
        dispatchStatus.textContent = '目标项目 ID 格式无效。';
        dispatchStatus.hidden = false;
        return;
      }
      if (!goal) {
        dispatchStatus.textContent = '请填写子任务目标。';
        dispatchStatus.hidden = false;
        return;
      }
      const payload = { project: targetProject, goal, request_id: dispatchReqId };
      if (toMember) payload.to_member = toMember;
      if (prompt) payload.prompt = prompt;
      if (command.length) payload.command = command;

      sendBtn.disabled = true;
      dispatchStatus.textContent = '正在派发子任务并生成审批/协作卡…';
      dispatchStatus.hidden = false;
      dispatchStatus.setAttribute('aria-busy', 'true');
      try {
        const res = await requestWithConfirm(`/api/vessel/plugins/${encodeURIComponent(plugin.id)}/dispatch`, {
          method: 'POST',
          body: payload,
        });
        if (signal?.aborted) return;
        const workId = res?.work_id || res?.dispatch?.work_id || res?.card?.work_id || '';
        dispatchReqId = makeRequestId();
        goalInput.value = '';
        promptInput.value = '';
        cmdInput.value = '';
        form.hidden = true;
        pluginFeedback.textContent = workId
          ? `插件「${plugin.id}」已派发子任务 ${workId}。`
          : `插件「${plugin.id}」子任务派发成功。`;
        await loadPlugins(true);
      } catch (cause) {
        if (!signal?.aborted) {
          dispatchStatus.textContent = cause?.cancelled ? '已取消派发子任务。' : describeError(cause, '派发子任务失败。');
          dispatchStatus.hidden = false;
        }
      } finally {
        sendBtn.disabled = false;
        dispatchStatus.setAttribute('aria-busy', 'false');
      }
    });

    return form;
  }

  const pluginBody = el('div', null, 'vs-grid');
  pluginCard.append(pluginHead, pluginFeedback, submitForm, pluginBody, approveDialog);
  if (guard?.dialog) pluginCard.append(guard.dialog);

  function renderPlugins() {
    pluginBody.replaceChildren();
    if (!pluginsList.length) {
      pluginBody.append(el('p', '暂无已提交或已审批的自研插件。', 'vs-muted vs-empty'));
      return;
    }
    for (const plugin of pluginsList) {
      const meta = pluginStatusMeta(plugin.status);
      const caps = Array.isArray(plugin.capabilities) ? plugin.capabilities : [];
      const projs = Array.isArray(plugin.projects) ? plugin.projects : [];
      const item = el('article', null, 'pod-ann-item');

      const header = el('div', null, 'pod-badges');
      header.append(
        el('strong', plugin.name || plugin.id),
        el('code', plugin.id),
        el('code', `v${plugin.version || '0.0.0'}`),
        badge(meta.label, meta.tone),
        badge(plugin.resident ? '常驻' : '按需', plugin.resident ? 'info' : ''),
      );
      if (Number.isSafeInteger(plugin.pid) && plugin.pid > 0) {
        header.append(el('code', `PID ${plugin.pid}`));
      }
      if (Number.isSafeInteger(plugin.restarts) && plugin.restarts > 0) {
        header.append(badge(`重启 ${plugin.restarts} 次`, 'warn'));
      }
      item.append(header);

      if (plugin.description) item.append(el('p', plugin.description, 'vs-copy'));

      const detailLine = [
        plugin.entrypoint ? `入口 ${plugin.entrypoint}` : '',
        plugin.sha256 ? `SHA-256 ${String(plugin.sha256).slice(0, 16)}…` : '',
        plugin.author ? `提交者 ${plugin.author}` : '',
        plugin.approved_by ? `审批 ${plugin.approved_by}${plugin.approved_at ? ` (${formatTs(plugin.approved_at)})` : ''}` : '',
      ].filter(Boolean).join(' · ');
      const detailNode = el('p', detailLine, 'vs-muted');
      if (plugin.sha256) detailNode.title = `完整 SHA-256：${plugin.sha256}`;
      item.append(detailNode);

      const capRow = el('div', null, 'pod-badges');
      for (const cap of caps) capRow.append(badge(CAPABILITY_LABELS[cap] || cap, 'info'));
      if (projs.length) capRow.append(el('span', `授权项目：${projs.join('、')}`, 'vs-muted'));
      if (capRow.childNodes.length) item.append(capRow);

      if (plugin.last_error) {
        item.append(el('p', `最近错误：${plugin.last_error}`, 'pod-guard-warn'));
      }

      const actions = el('div', null, 'vs-toolbar');

      // 嵌入式只读摘要面板
      let panelBox = null;
      if (meta.running && caps.includes('ui_panel')) {
        panelBox = createExtPanelBox(plugin);
        const panelToggle = btn('查看插件面板', () => {
          const nextOpen = panelBox.wrap.hidden;
          panelBox.wrap.hidden = !nextOpen;
          panelToggle.textContent = nextOpen ? '收起插件面板' : '查看插件面板';
          panelToggle.setAttribute('aria-expanded', String(nextOpen));
          if (nextOpen) void panelBox.loadPanel();
        });
        panelToggle.setAttribute('aria-expanded', 'false');
        actions.append(panelToggle);
      }

      // 派发子任务入口
      let dispatchForm = null;
      if (meta.running && caps.includes('dispatch_subtasks') && canWrite && !readOnly) {
        dispatchForm = createDispatchForm(plugin);
        const dispatchToggle = btn('派发子任务', () => {
          const nextOpen = dispatchForm.hidden;
          dispatchForm.hidden = !nextOpen;
          dispatchToggle.setAttribute('aria-expanded', String(nextOpen));
        });
        dispatchToggle.setAttribute('aria-expanded', 'false');
        actions.append(dispatchToggle);
      }

      // 管理员审批 / 启停 / 撤销操作（按 pluginId 施加在途锁，防止连点并发提交）
      if (pluginsCanManage && !readOnly) {
        const actionBusy = busyPluginIds.has(plugin.id);
        const addAdminBtn = (label, onClick, cls = '') => {
          const b = btn(label, onClick, cls);
          b.disabled = actionBusy;
          actions.append(b);
        };
        if (meta.canApprove) addAdminBtn('审批并核验', () => openApproveDialog(plugin), 'vs-gold');
        if (meta.canReject) addAdminBtn('驳回', () => { void runAdminAction(plugin.id, 'reject', {}, '驳回'); });
        if (meta.canStart) addAdminBtn('启动', () => { void runAdminAction(plugin.id, 'start', {}, '启动'); }, 'vs-gold');
        if (meta.canStop) addAdminBtn('停止', () => { void runAdminAction(plugin.id, 'stop', {}, '停止'); });
        if (meta.canRevoke) {
          const armed = armedRevokeId === plugin.id;
          addAdminBtn(armed ? '确认永久撤销' : '撤销', () => {
            if (busyPluginIds.has(plugin.id)) return;
            if (armedRevokeId !== plugin.id) {
              armedRevokeId = plugin.id;
              pluginFeedback.textContent = `再次点击「确认永久撤销」将终止插件「${plugin.id}」并吊销其运行时令牌。`;
              renderPlugins();
              return;
            }
            void runAdminAction(plugin.id, 'revoke', {}, '撤销');
          });
        }
      }

      if (actions.childNodes.length) item.append(actions);
      if (panelBox) item.append(panelBox.wrap);
      if (dispatchForm) item.append(dispatchForm);
      pluginBody.append(item);
    }
  }

  // ---------- 3. 插件派发子任务记录卡片 ----------
  const dispatchCard = el('section', null, 'vs-card');
  const dispatchBody = el('div', null, 'vs-grid');
  dispatchCard.append(el('h2', '插件子任务派发记录'), dispatchBody);

  function renderDispatches() {
    dispatchBody.replaceChildren();
    if (!dispatchesList.length) {
      dispatchBody.append(el('p', '暂无插件派发记录。', 'vs-muted vs-empty'));
      return;
    }
    const ul = el('ul', null, 'vs-list');
    for (const row of dispatchesList) {
      const li = el('li');
      const box = el('div');
      const head = el('div', null, 'pod-badges');
      head.append(
        badge(row.plugin_id || 'plugin', 'info'),
        el('code', row.work_id || row.id || '—'),
        el('span', row.project_id || '', 'vs-muted'),
      );
      box.append(head);
      if (row.goal) box.append(el('p', row.goal, 'vs-copy'));
      const sub = [
        row.to_member ? `指派给 ${row.to_member}` : '',
        row.dispatched_by ? `发起 ${row.dispatched_by}` : '',
        row.created_at ? formatTs(row.created_at) : '',
      ].filter(Boolean).join(' · ');
      if (sub) box.append(el('p', sub, 'vs-muted'));
      li.append(box);
      ul.append(li);
    }
    dispatchBody.append(ul);
  }

  async function loadPlugins(keepStatus = false) {
    if (typeof request !== 'function') return;
    const current = ++pluginTicket;
    pluginRefreshBtn.disabled = true;
    if (!keepStatus) pluginFeedback.textContent = '正在读取自研插件列表…';
    pluginFeedback.setAttribute('aria-busy', 'true');
    try {
      const res = await request('/api/vessel/plugins');
      if (signal?.aborted || current !== pluginTicket) return;
      pluginsCanManage = res?.can_manage === true;
      pluginsList = Array.isArray(res?.plugins) ? res.plugins : [];
      dispatchesList = Array.isArray(res?.dispatches) ? res.dispatches : [];
      armedRevokeId = '';
      if (!keepStatus) pluginFeedback.textContent = `共 ${pluginsList.length} 个插件 · ${dispatchesList.length} 条派发记录`;
      renderPlugins();
      renderDispatches();
    } catch (cause) {
      if (!signal?.aborted && current === pluginTicket) {
        pluginFeedback.textContent = describeError(cause, '暂时无法读取自研插件列表。');
        renderPlugins();
        renderDispatches();
      }
    } finally {
      if (current === pluginTicket) {
        pluginRefreshBtn.disabled = false;
        pluginFeedback.setAttribute('aria-busy', 'false');
      }
    }
  }

  container.replaceChildren(compCard, pluginCard, dispatchCard);

  if (readOnly) {
    renderComponents();
    renderPlugins();
    renderDispatches();
  } else {
    void Promise.allSettled([loadComponents(), loadPlugins()]);
  }

  return () => {
    compTicket += 1;
    pluginTicket += 1;
    busyPluginIds.clear();
    if (approveDialog.open) approveDialog.close();
  };
}
