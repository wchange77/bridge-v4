import { invoke, listen } from './native.ts';
import { matchDiscoveredRepo, type DiscoveredRepo, type Partner, type Suite, type TestView, type Worktree } from './desk.ts';
import { createRecallExpander } from './inc-panels.ts';
import { formatCleanConfirm, type RawRecallSlice } from './workbench.ts';
import {
  classifyGuardError, isLanHttpOrigin, isValidDeviceToken, isValidMemberToken,
  JOIN_CONFIG_LIMIT, VESSEL_PROJECT_LIMIT, parseVesselJoinConfig,
} from './panel-logic.ts';

interface Help { project_id: string; work_id: string; repo: string; branch: string; goal: string; criteria: string[]; prompt: string; to_member: string }
interface Target { path: string; blake2b: string }
interface Offer { id: string; targets: Target[] }
interface View {
  connected: boolean;
  configured: boolean;
  endpoint?: string | null;
  projects: string[];
  revoked_projects?: string[];
  auth_expired?: boolean;
  has_member_token?: boolean;
  lan_http_direct?: boolean;
  notice?: string | null;
  help: Help[];
  cleanup: Offer[];
  local_llm_url?: string | null;
  local_llm_model?: string | null;
}
interface LocalJoinBundle {
  schema: string;
  vessel_url: string;
  intel_url?: string | null;
  local_llm_url?: string | null;
  local_llm_model?: string | null;
  clean_signing_key?: string | null;
  projects: Array<{ project_id: string; repo: string }>;
}
interface CleanSettings { enabled: boolean; roots: string[] }
interface UndoItem { id: string; key: string; paths: string[] }
interface Preview {
  ticket: string;
  offer: Offer;
  guard_warnings?: string[];
  requires_guard_confirm?: boolean;
}
interface DiskUsage { used_pct: number | null; used: number | null; total: number | null; free: number | null }
interface Health { enabled: boolean; error: string | null; preview: { status: string; disks: DiskUsage[] }; local: { logical_cpus: number | null; memory_used_percent: number | null; load_1m: number | null } }
interface SkillEntry { id: string; version: string; license: string; sha256: string }
interface CatalogHit {
  path: string;
  trail?: string[];
  excerpt?: string;
  spilled?: boolean;
  recall_id?: string | null;
  total_bytes?: number;
  sha256?: string;
}
interface CatalogData {
  resources?: { uri: string }[];
  hits?: CatalogHit[];
  skills?: SkillEntry[];
  format_version?: number;
  pioneers?: { dispatches?: Brief[]; pioneers?: Brief[] };
  upstream?: { ubuntu?: { feed_items?: Brief[] } };
}
interface Brief { title?: string; name?: string; summary?: string; description?: string }
interface Api {
  present(id: string): Promise<boolean>;
  confirm(action: string, target: string, scope: string): Promise<boolean>;
  report(error: unknown): void;
  project(): { repo: string; partner: Partner; suite: Suite };
  active(): number | undefined;
  cageConfig(): Promise<{ fixed: { ip: string; asn: number }; exclusive: true } | undefined>;
  onInbox(count: number): void;
  onWork(launch: { terminal: number; worktrees: Worktree[] }): void;
  onProof(id: number, result: TestView, allowed: boolean): void;
  onModelChange(url: string | null, model?: string | null): void;
  onVesselState?(state: { connected: boolean; projects: string[]; hasMemberToken: boolean }): void;
  discoveredRepos?(): readonly DiscoveredRepo[];
}

const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (id: string) => el<HTMLButtonElement>(id);
const field = (id: string) => el<HTMLInputElement>(id);
const select = (id: string) => el<HTMLSelectElement>(id);

const LAN_HTTP_NOTICE = '内网/Tailscale HTTP 直连（公网请用 HTTPS）';
const MISSING_MEMBER_TOKEN_HINT = '请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试。';

export function setupVessel(api: Api) {
  let view: View = { connected: false, configured: false, projects: [], help: [], cleanup: [] };
  let cardKey = '';
  let lastNotice = '';
  let refreshId = 0;
  const invokeSafely = (action: () => Promise<void>) => () => { void action().catch(api.report); };

  async function runWithGuardConfirm<T>(
    action: string,
    target: string,
    call: (confirmGuard: boolean) => Promise<T>,
  ): Promise<T | undefined> {
    try {
      return await call(false);
    } catch (error) {
      const classified = classifyGuardError(error);
      if (classified.kind !== 'confirm') throw error;
      if (!view.has_member_token) {
        throw new Error(`${classified.message} ${MISSING_MEMBER_TOKEN_HINT}`);
      }
      if (!await api.confirm(action, target, classified.message)) return undefined;
      return call(true);
    }
  }

  function card(label: string, action: () => Promise<void>, detail = '') {
    const item = document.createElement('button');
    item.type = 'button';
    item.className = 'gold-card';
    item.textContent = label;
    if (detail) item.title = detail;
    item.onclick = invokeSafely(action);
    return item;
  }

  async function helpDialog(help: Help) {
    if (el<HTMLDialogElement>('help-dialog').open) return;
    for (const [id, value] of Object.entries({
      'work-id': help.work_id, repo: help.repo, branch: help.branch, goal: help.goal, prompt: help.prompt,
    })) el(`help-${id}`).textContent = value;
    el('help-criteria').replaceChildren(...help.criteria.map((item) => {
      const line = document.createElement('li');
      line.textContent = item;
      return line;
    }));
    select('help-runner').value = 'orca';
    if (!await api.present('help-dialog')) return;
    const { partner, suite } = api.project();
    const runner = select('help-runner').value === 'cage'
      ? await api.cageConfig().then((config) => config && { kind: 'cage', ...config })
      : { kind: 'orca', partner };
    if (!runner) return;
    const launch = await runWithGuardConfirm<{ terminal: number; worktrees: Worktree[] }>(
      '多步门卫人工确认 · 接单',
      help.work_id,
      (confirmGuard) => invoke('vessel_accept', confirmGuard ? { expected: help, runner, suite, confirm_guard: true } : { expected: help, runner, suite }),
    );
    if (!launch) return;
    api.onWork(launch);
    await refresh();
  }

  async function refresh() {
    const request = ++refreshId;
    const snapshot = await invoke<View>('vessel_snapshot');
    if (refreshId !== request) return;
    view = snapshot;
    const key = JSON.stringify(view);
    if (key === cardKey) return;
    cardKey = key;
    const control = button('vessel-control');
    control.textContent = view.auth_expired
      ? '令牌失效 · 重新连接'
      : view.connected
        ? (view.lan_http_direct ? '舰艇已连接 · 内网 HTTP' : '舰艇已连接')
        : view.configured ? '舰艇等待连接' : '连接舰艇';
    control.dataset.state = view.auth_expired
      ? 'error'
      : view.connected ? 'connected' : view.configured ? 'waiting' : 'idle';
    control.title = view.notice ?? (view.connected && view.lan_http_direct ? LAN_HTTP_NOTICE : '');
    const hint = view.notice
      ?? (view.configured ? '正在等待团队项目上线。可继续在本机工作，或检查连接设置。'
        : '单机本地可用；拿到管理员的入舰配置和设备令牌后，点击上方连接舰艇。');
    el('vessel-mode-guide').hidden = view.connected && !view.notice;
    el('vessel-mode-hint').textContent = hint;
    if (view.notice && view.notice !== lastNotice) {
      lastNotice = view.notice;
      api.report(view.notice);
    } else if (!view.notice) {
      lastNotice = '';
    }
    button('catalog').disabled = !view.connected || !view.projects.length;
    api.onModelChange(view.local_llm_url ?? null, view.local_llm_model ?? null);
    api.onVesselState?.({
      connected: view.connected,
      projects: [...view.projects],
      hasMemberToken: Boolean(view.has_member_token),
    });
    const cleanActions = document.getElementById('clean-actions');
    if (cleanActions) cleanActions.hidden = view.cleanup.length === 0;
    const cards = el('cards');
    const focused = (document.activeElement as HTMLElement | null)?.dataset.card;
    cards.replaceChildren();
    for (const help of view.help) {
      const item = card(help.goal, () => helpDialog(help), `${help.repo} / ${help.branch}`);
      item.dataset.card = `${help.project_id}/${help.work_id}`;
      cards.append(item);
    }
    for (const offer of view.cleanup) {
      const item = card(`清理金卡（${offer.targets.length} 个文件）`, async () => {
        api.report('正在本机核对授权路径和 BLAKE2b');
        const preview = await invoke<Preview>('clean_preview', { id: offer.id });
        const plan = formatCleanConfirm(preview.offer.targets, preview.guard_warnings, preview.requires_guard_confirm);
        if (await api.confirm(plan.action, plan.target, plan.scope)) {
          await invoke('clean_execute', plan.confirmGuard ? { ticket: preview.ticket, confirm_guard: true } : { ticket: preview.ticket });
          api.report('已搬入同盘待删除区。回执会随连接送出。');
          await refresh();
        } else {
          await invoke('clean_cancel', { ticket: preview.ticket });
        }
      });
      item.dataset.card = offer.id;
      cards.append(item);
    }
    if (!cards.childElementCount) {
      const empty = document.createElement('p');
      empty.className = 'muted inbox-empty';
      empty.textContent = '暂无待办';
      cards.append(empty);
    }
    if (focused) ([...cards.querySelectorAll('button')].find((item) => item.dataset.card === focused) ?? cards.querySelector('button') ?? cards).focus();
    api.onInbox(view.help.length + view.cleanup.length);
  }

  async function evidence() {
    const id = api.active();
    if (id === undefined) return;
    const result = await invoke<[TestView, boolean] | null>('vessel_evidence', { id });
    if (result) api.onProof(id, result[0], result[1] && view.connected);
  }

  setupVesselJoin(api, () => view.configured, () => view.endpoint ?? '', async () => { await refresh(); await evidence(); });

  button('clean-settings-link').onclick = () => button('clean-control').click();
  const cleanHistoryLink = document.getElementById('clean-history-link');
  if (cleanHistoryLink) cleanHistoryLink.onclick = () => button('clean-history').click();
  button('clean-control').onclick = invokeSafely(async () => {
    const old = await invoke<CleanSettings>('clean_settings');
    field('cleanup-enabled').checked = old.enabled;
    const input = el<HTMLTextAreaElement>('cleanup-roots');
    input.value = old.roots.join('\n');
    const confirmSave = await api.present('cleanup-config');
    const revoke = el<HTMLDialogElement>('cleanup-config').returnValue === 'revoke';
    if (!confirmSave && !revoke) return;
    const enabled = !revoke && field('cleanup-enabled').checked;
    const roots = revoke ? old.roots : input.value.split(/\r?\n/).map((root) => root.trim()).filter(Boolean);
    if (enabled && !await api.confirm('授权本机清理目录', roots.join('\n'), '舰艇只会收到路径别名。每张金卡都要由机主确认')) return;
    await invoke('clean_configure', { settings: { enabled, roots } });
    api.report(enabled ? '已保存本机白名单' : '已撤回本机清理授权');
    await refresh();
  });

  button('clean-history').onclick = invokeSafely(async () => {
    const items = await invoke<UndoItem[]>('clean_history');
    const container = el('cleanup-batches');
    container.replaceChildren();
    if (!items.length) container.textContent = '没有可恢复的批次';
    for (const item of items) {
      container.append(card(`${item.id} · ${item.paths.length} 个文件`, async () => {
        el<HTMLDialogElement>('cleanup-history').close();
        if (await api.confirm('恢复到原路径', item.paths.join('\n'), '逐项核验，不覆盖原路径已有文件')) {
          await invoke('clean_undo', { key: item.key });
          api.report('已恢复到原路径');
        }
      }));
    }
    await api.present('cleanup-history');
  });

  async function showHealth() {
    const data = await invoke<Health>('vessel_health');
    const toggle = field('health-enabled');
    toggle.checked = data.enabled;
    toggle.disabled = !view.configured;
    const disks = data.preview.disks.map(({ used_pct, used, total, free }) => {
      const valid = [used_pct, used, total, free].every((value) => value !== null && Number.isFinite(value) && value >= 0)
        && used_pct! <= 100 && total! > 0 && used! <= total! && free! <= total!;
      return valid ? { used_pct, used, total, free } : { used_pct: null, used: null, total: null, free: null };
    });
    el('health-json').textContent = JSON.stringify({ status: data.preview.status, disks }, null, 2);
    const { logical_cpus, memory_used_percent, load_1m } = data.local;
    const memory = memory_used_percent !== null && memory_used_percent >= 0 && memory_used_percent <= 100 ? `${memory_used_percent}%` : '—';
    el('health-local').textContent = `本机 · CPU ${logical_cpus ?? '—'} 核 · 内存 ${memory} · 负载 ${load_1m ?? '—'}`;
    el('health-status').textContent = data.error ?? (data.enabled ? '已开启 · 连接期间上报' : view.configured ? '当前关闭' : '连接舰艇后可开启');
    el('health-status').dataset.state = data.error ? 'error' : data.enabled ? 'ok' : '';
  }
  button('health-control').onclick = invokeSafely(async () => {
    await showHealth();
    await api.present('health-dialog');
  });
  field('health-enabled').onchange = invokeSafely(async () => {
    const toggle = field('health-enabled');
    const focused = document.activeElement === toggle;
    toggle.disabled = true;
    try { await invoke('vessel_health_set', { enabled: toggle.checked }); }
    finally {
      await showHealth();
      if (focused && document.activeElement === document.body && el<HTMLDialogElement>('health-dialog').open) toggle.focus();
    }
  });

  async function submitProof(prepare: boolean): Promise<boolean> {
    const id = api.active();
    const action = prepare ? '登记项目舱证据' : '交回舰艇';
    const scope = prepare ? '登记已发布分支的提交，等待独立测试和评审'
      : '发送提交哈希、测试退出码和文件改动统计，由舰艇核对独立验收记录';
    if (id === undefined || !await api.confirm(action, '当前已验真的提交', scope)) return false;
    if (prepare) {
      await invoke('vessel_proof', { id, prepare });
    } else {
      const done = await runWithGuardConfirm(
        '多步门卫人工确认 · 交回舰艇',
        '当前已验真的提交',
        async (confirmGuard) => {
          await invoke('vessel_proof', confirmGuard ? { id, prepare, confirm_guard: true } : { id, prepare });
          return true;
        },
      );
      if (!done) return false;
    }
    api.report(prepare ? '项目舱已登记提交' : '舰艇验收通过，已在项目群聊回帖');
    await evidence();
    return true;
  }

  for (const [control, prepare] of [['request-review', true], ['hand-back', false]] as const) {
    button(control).onclick = invokeSafely(async () => {
      await submitProof(prepare);
    });
  }

  const catalog = setupCatalog(api, () => view.projects, () => Boolean(view.has_member_token));
  void listen('vessel-gold', () => { void refresh().catch(api.report); }).catch(api.report);
  void refresh().catch(api.report);
  setInterval(() => {
    void refresh().then(evidence).catch(() => {});
    if (el<HTMLDialogElement>('health-dialog').open && !field('health-enabled').disabled) void showHealth().catch(api.report);
  }, 2000);
  return { ...catalog, evidence, submitProof };
}

function setupVesselJoin(
  api: Api,
  configured: () => boolean,
  currentEndpoint: () => string,
  refresh: () => Promise<void>,
) {
  const dialog = el<HTMLDialogElement>('vessel-config');
  const form = dialog.querySelector('form')!;
  const paste = el<HTMLTextAreaElement>('vessel-join-json');
  const joinStatus = el('vessel-join-status');
  const connectionError = el('vessel-config-error');
  const rows = el('vessel-projects');
  const add = button('vessel-project-add');
  const token = field('vessel-token');
  const memberToken = field('vessel-member-token');
  const model = field('vessel-local-model');
  const modelName = field('vessel-local-model-name');
  const advanced = el<HTMLDetailsElement>('vessel-advanced');
  const inputs = new Map<HTMLFieldSetElement, { id: HTMLInputElement; repo: HTMLInputElement; path: HTMLInputElement }>();

  button('unlink').onclick = () => dialog.close('disconnect');

  function indexProjects() {
    let number = 0;
    for (const [row, fields] of inputs) {
      const suffix = ++number === 1 ? '' : `-${number}`;
      row.querySelector('legend')!.textContent = `项目 ${number}`;
      fields.id.id = `vessel-project-id${suffix}`;
      fields.repo.id = `vessel-repo${suffix}`;
      fields.path.id = `vessel-local${suffix}`;
    }
    add.disabled = inputs.size >= VESSEL_PROJECT_LIMIT;
  }

  function addProject(projectId = '', repository = '', localPath = '') {
    const row = document.createElement('fieldset');
    row.className = 'vessel-project';
    row.append(document.createElement('legend'));
    function input(label: string, value: string, placeholder: string) {
      const wrap = document.createElement('label');
      wrap.textContent = label;
      const entry = document.createElement('input');
      entry.autocomplete = 'off';
      entry.spellcheck = false;
      entry.value = value;
      entry.placeholder = placeholder;
      wrap.append(entry);
      row.append(wrap);
      return entry;
    }
    const id = input('项目 ID', projectId, '例如 alpha');
    const repo = input('仓库标识', repository, '例如 bridge 或 owner/repo');
    const path = input('对应的本机公开仓库（可选）', localPath, '可留空；仅接代码金卡时需填写');
    const remove = document.createElement('button');
    remove.type = 'button';
    remove.className = 'text-button';
    remove.textContent = projectId ? `移除 ${projectId}` : '移除此项目';
    remove.onclick = () => {
      row.remove();
      inputs.delete(row);
      indexProjects();
      add.focus();
    };
    row.append(remove);
    rows.append(row);
    inputs.set(row, { id, repo, path });
    indexProjects();
    return id;
  }

  const readProjects = () => Array.from(inputs.values(), ({ id, repo, path }) => ({
    project_id: id.value.trim(), repo: repo.value.trim(), path: path.value.trim(),
  })).filter(({ project_id, repo }) => project_id || repo);

  const originInput = field('vessel-origin');
  const intelInput = field('vessel-intel-origin');
  const updateDirectHttpHint = () => {
    const direct = isLanHttpOrigin(originInput.value) || isLanHttpOrigin(intelInput.value);
    if (direct && joinStatus.dataset.state !== 'error') {
      joinStatus.dataset.state = '';
      joinStatus.textContent = LAN_HTTP_NOTICE;
    } else if (!direct && joinStatus.textContent === LAN_HTTP_NOTICE) {
      joinStatus.textContent = '';
    }
  };
  originInput.oninput = updateDirectHttpHint;
  intelInput.oninput = updateDirectHttpHint;

  paste.maxLength = JOIN_CONFIG_LIMIT + 1;
  paste.oninput = () => {
    paste.removeAttribute('aria-invalid');
    joinStatus.textContent = '';
  };
  button('vessel-join-apply').onclick = () => {
    try {
      const config = parseVesselJoinConfig(paste.value);
      const previous = new Map(readProjects().map((item) => [item.project_id, item]));
      originInput.value = config.endpoint;
      intelInput.value = config.intel_endpoint ?? '';
      field('vessel-clean-key').value = config.clean_signing_key ?? '';
      model.value = config.local_llm_url ?? '';
      modelName.value = config.local_llm_model ?? '';
      if (config.intel_endpoint || config.clean_signing_key || config.local_llm_url || config.local_llm_model) {
        advanced.open = true;
      }
      rows.replaceChildren();
      inputs.clear();
      const discovered = api.discoveredRepos?.() ?? [];
      for (const { project_id, repo } of config.projects) {
        const old = previous.get(project_id);
        const matched = old?.repo === repo && old.path ? old.path : (matchDiscoveredRepo(project_id, repo, discovered)?.path ?? '');
        addProject(project_id, repo, matched);
      }
      indexProjects();
      paste.value = '';
      paste.removeAttribute('aria-invalid');
      connectionError.textContent = '';
      joinStatus.dataset.state = 'ok';
      const directNote = isLanHttpOrigin(config.endpoint) || (config.intel_endpoint ? isLanHttpOrigin(config.intel_endpoint) : false)
        ? `（${LAN_HTTP_NOTICE}）` : '';
      joinStatus.textContent = `已回填 ${config.projects.length} 个项目${directNote}。填入设备令牌即可直接连接（本机目录可按需再填）。`;
      token.focus();
    } catch (error) {
      paste.setAttribute('aria-invalid', 'true');
      joinStatus.dataset.state = 'error';
      joinStatus.textContent = error instanceof Error ? error.message : '无法读取入舰配置。';
      paste.focus();
    }
  };
  add.onclick = () => addProject().focus();
  addProject();

  function connectArgs() {
    const projects = readProjects();
    const config = parseVesselJoinConfig(JSON.stringify({
      schema: 'bridge-vessel-join-v1', vessel_url: originInput.value,
      intel_url: intelInput.value, clean_signing_key: field('vessel-clean-key').value,
      local_llm_url: model.value, local_llm_model: modelName.value,
      projects: projects.map(({ project_id, repo }) => ({ project_id, repo })),
    }));
    const device = token.value.trim();
    const member = memberToken.value.trim();
    if (!isValidDeviceToken(device)) throw new Error('请输入有效的 bvl_ 设备令牌（body 32–80 字符）。');
    if (member && !isValidMemberToken(member)) throw new Error('项目舱成员令牌须以 bm_ 开头（body 32–80 字符），也可留空。');
    return {
      request: {
        endpoint: config.endpoint, intel_endpoint: config.intel_endpoint, clean_signing_key: config.clean_signing_key,
        token: device, member_token: member || null,
        local_llm_url: config.local_llm_url, local_llm_model: config.local_llm_model,
        projects: config.projects.map((entry, i) => ({ ...entry, path: projects[i].path || null })),
      },
    };
  }

  const control = button('vessel-control');
  control.onclick = async () => {
    if (control.disabled || dialog.open) return;
    button('unlink').hidden = !configured();
    connectionError.textContent = '';
    if (!originInput.value.trim()) {
      const activeEndpoint = currentEndpoint().trim();
      if (activeEndpoint) {
        originInput.value = activeEndpoint;
      } else {
        try {
          const localBundle = await invoke<LocalJoinBundle | null>('vessel_local_join_bundle');
          if (localBundle && localBundle.schema === 'bridge-vessel-join-v1') {
            paste.value = JSON.stringify(localBundle);
            button('vessel-join-apply').click();
            joinStatus.textContent = `已自动发现本机舰艇配置（${localBundle.projects.length} 个项目），填入设备令牌即可连接。`;
          }
        } catch {
          // Non-Tauri browser smoke or no local join-bundle.json present; ignore cleanly.
        }
      }
    }
    updateDirectHttpHint();
    advanced.open = Boolean(
      intelInput.value.trim()
      || field('vessel-clean-key').value.trim()
      || model.value.trim()
      || modelName.value.trim(),
    );
    const first = inputs.values().next().value;
    if (first && !first.path.value && !first.id.value && !first.repo.value) first.path.value = api.project().repo;
    const close = new AbortController();
    let args: ReturnType<typeof connectArgs> | undefined;
    form.addEventListener('submit', (event) => {
      if ((event.submitter as HTMLButtonElement | null)?.value !== 'confirm') return;
      try { args = connectArgs(); }
      catch (error) {
        event.preventDefault();
        event.stopImmediatePropagation();
        const message = error instanceof Error ? error.message : '请核对连接设置。';
        if (/成员令牌|公钥|小模型|智力中枢|Intel 地址|本地模型名称/.test(message)) advanced.open = true;
        connectionError.textContent = message;
        connectionError.scrollIntoView({ block: 'nearest' });
      }
    }, { signal: close.signal });
    const confirmed = await api.present('vessel-config');
    close.abort();
    token.value = '';
    memberToken.value = '';
    paste.value = '';
    paste.removeAttribute('aria-invalid');
    joinStatus.textContent = '';
    const disconnect = dialog.returnValue === 'disconnect';
    if (!disconnect && !(confirmed && args)) return;
    control.disabled = true;
    try {
      if (disconnect) {
        await invoke('vessel_disconnect');
        model.value = '';
        modelName.value = '';
      } else if (args) {
        await invoke('vessel_connect', args);
      }
      api.onModelChange(
        disconnect ? null : args?.request.local_llm_url ?? null,
        disconnect ? null : args?.request.local_llm_model ?? null,
      );
      await refresh();
    } catch (error) { api.report(error); }
    finally {
      control.disabled = false;
      if (document.activeElement === document.body) control.focus({ preventScroll: true });
    }
  };
}

function setupCatalog(api: Api, projects: () => string[], hasMemberToken: () => boolean) {
  const pane = el<HTMLDialogElement>('catalog-dialog');
  const project = select('catalog-project');
  const kind = select('catalog-kind');
  const query = field('catalog-query');
  const results = el('catalog-results');
  const status = el('catalog-status');
  const lock = el('catalog-selection');
  const lockJson = el('catalog-lock-json');
  const exportLock = button('catalog-export');
  const selected = new Map<string, SkillEntry>();
  let recalled: { id: string; project: string; label: string }[] = [];
  let generation = 0;
  function note(text: string, state: '' | 'loading' | 'error' = '') {
    status.textContent = text;
    status.dataset.state = state;
    results.setAttribute('aria-busy', String(state === 'loading'));
  }
  function reset() {
    generation += 1;
    results.replaceChildren();
    note('');
    selected.clear();
    lock.hidden = true;
    lockJson.hidden = true;
    exportLock.hidden = true;
    el('catalog-query-label').hidden = !['kb', 'tree'].includes(kind.value);
    button('catalog-search').textContent = kind.value === 'kb' ? '查询' : '读取';
    button('catalog-search').disabled = false;
  }
  function entry(title: string, text: string) {
    const row = document.createElement('article');
    row.className = 'catalog-entry';
    const heading = document.createElement('strong');
    heading.textContent = title;
    const body = document.createElement('p');
    body.textContent = text;
    row.append(heading, body);
    return row;
  }
  function skills(rows: SkillEntry[]) {
    lock.hidden = !rows.length;
    button('catalog-lock').disabled = true;
    for (const { id, version, license, sha256 } of rows) {
      const label = document.createElement('label');
      label.className = 'inline-check catalog-entry';
      const check = document.createElement('input');
      check.type = 'checkbox';
      const title = `${id} · ${version} · ${license}`;
      check.onchange = () => {
        const key = `${id}@${version}`;
        if (check.checked) selected.set(key, { id, version, license, sha256 });
        else selected.delete(key);
        button('catalog-lock').disabled = !selected.size;
        lockJson.hidden = true;
        exportLock.hidden = true;
      };
      label.append(check, title);
      results.append(label);
    }
  }
  button('catalog-lock').onclick = () => {
    lockJson.textContent = JSON.stringify({ format_version: 1, skills: Array.from(selected.values()) }, null, 2);
    lockJson.hidden = false;
    exportLock.hidden = false;
  };
  exportLock.onclick = () => {
    const url = URL.createObjectURL(new Blob([`${lockJson.textContent}\n`], { type: 'application/json' }));
    const link = document.createElement('a');
    link.href = url;
    link.download = 'skills.lock';
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  };
  const confirmRecall = (proj: string, recallId: string) => async (offset: number, limit: number, reason: string): Promise<RawRecallSlice | null> => {
    if (!hasMemberToken()) {
      throw new Error(`${reason} ${MISSING_MEMBER_TOKEN_HINT}`);
    }
    if (!await api.confirm('多步门卫人工确认 · 召回全文', recallId, reason)) return null;
    return invoke<RawRecallSlice>('vessel_recall', { project: proj, id: recallId, offset, limit, confirm_guard: true });
  };
  async function search() {
    const focused = document.activeElement === button('catalog-search');
    reset();
    const request = generation;
    const term = query.value.trim();
    if (kind.value === 'kb' && !term) {
      note('请输入检索词');
      query.focus();
      return;
    }
    button('catalog-search').disabled = true;
    note('读取中', 'loading');
    try {
      let result: CatalogData;
      try {
        result = await invoke<CatalogData>('vessel_catalog', { kind: kind.value, project: project.value, query: term });
      } catch (firstError) {
        const classified = classifyGuardError(firstError);
        if (classified.kind !== 'confirm') throw firstError;
        if (!hasMemberToken()) throw new Error(`${classified.message} ${MISSING_MEMBER_TOKEN_HINT}`);
        if (!await api.confirm('多步门卫人工确认 · 读取资料', project.value, classified.message)) {
          if (request === generation) note(`${classified.message}（已取消确认）`, 'error');
          return;
        }
        result = await invoke<CatalogData>('vessel_catalog', {
          kind: kind.value, project: project.value, query: term, confirm_guard: true,
        });
      }
      if (request !== generation || !pane.open) return;
      if (result.hits) recalled = [];
      for (const hit of result.hits ?? []) {
        const card = entry(hit.path, [hit.trail?.join(' / '), hit.excerpt].filter(Boolean).join('\n'));
        if (hit.recall_id) {
          const recallId = hit.recall_id;
          const proj = project.value;
          recalled.push({ id:recallId, project:proj, label:hit.path });
          card.append(createRecallExpander(
            recallId,
            (offset, limit) => invoke<RawRecallSlice>('vessel_recall', { project: proj, id: recallId, offset, limit }),
            hit.total_bytes,
            term,
            confirmRecall(proj, recallId),
          ));
        }
        results.append(card);
      }
      if (result.skills) skills(result.skills);
      const briefs = [...(result.upstream?.ubuntu?.feed_items ?? []), ...(result.pioneers?.dispatches ?? []), ...(result.pioneers?.pioneers ?? [])];
      for (const brief of briefs) {
        const title = brief.title ?? brief.name;
        if (title) results.append(entry(title, brief.summary ?? brief.description ?? ''));
      }
      note(results.childElementCount ? '' : '没有可显示的项目资料');
    } catch (error) {
      if (request === generation) note(error instanceof Error ? error.message : String(error), 'error');
    } finally {
      if (request === generation) {
        button('catalog-search').disabled = false;
        if (focused && pane.open && document.activeElement === document.body) button('catalog-search').focus();
      }
    }
  }
  function open(proj?: string, recallId?: string) {
    if (pane.open) return;
    const allowed = projects();
    if (proj && !allowed.includes(proj)) return;
    project.replaceChildren(...allowed.map((id) => new Option(id, id)));
    if (proj) project.value = proj;
    query.value = '';
    reset();
    const request = generation;
    void api.present('catalog-dialog').then(reset);
    if (recallId && project.value) {
      const target = project.value;
      const box = createRecallExpander(
        recallId,
        (offset,limit) => invoke<RawRecallSlice>('vessel_recall', { project:target, id:recallId, offset, limit }),
        undefined,
        '',
        confirmRecall(target, recallId),
      );
      results.append(box);
      const toggle = box.querySelector('button')!;
      toggle.focus();
      toggle.click();
      return;
    }
    void invoke<CatalogData>('vessel_catalog', { kind: 'resources', project: project.value, query: '' }).catch((error: unknown) => {
      if (request === generation && pane.open) note(String(error), 'error');
    });
  }
  button('catalog').onclick = () => open();
  kind.onchange = reset;
  project.onchange = reset;
  button('catalog-search').onclick = () => { void search(); };
  query.onkeydown = (event) => {
    if (event.key === 'Enter') { event.preventDefault(); void search(); }
  };
  return { open, recalled: () => recalled.filter((item) => projects().includes(item.project)) };
}
