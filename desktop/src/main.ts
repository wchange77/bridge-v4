import { boundedDiffRange, DIFF_LINE_HEIGHT, displayDiffLine, requireDiffWindow } from './diff-index.ts';
import { OFFLINE_DIFF_LIMIT } from './diff-analysis.ts';
import { setupDiffNavigation } from './diff-navigation.ts';
import { setupPaneLayout } from './pane-layout.ts';
import { setupPalette, type Command } from './command-palette.ts';
import { TerminalPane } from './terminal.ts';
import { invoke, isTauri, listen, stateNames, type TerminalChunk, type TerminalState } from './native.ts';
import {
  buildMcpClientConfig,
  phaseName,
  partnerName,
  providerName,
  proofChecks,
  type DiscoveredRepo,
  type HostDiscovery,
  type Partner,
  type Provider,
  type Slot,
  type Snapshot,
  type Suite,
  type TestView,
  type Worktree,
} from './desk.ts';
import {
  classifyDiffLine,
  egressPrefillValues,
  intents,
  isValidRecallId,
  isValidWorkId,
  resolveIntent,
  restoredFocusKey,
  skillMention,
  skillOptions,
  statusLine,
  updateTerminal,
  type DiffLine,
  type Intent,
  type HandoverSummary,
} from './workbench.ts';
import { readCurrentEgress, setupNetPanel } from './net-panel.ts';
import { setupAgyPanel, setupCallsPanel, setupDiffAndToolSummary, setupHandoverPanel } from './inc-panels.ts';
import { canUseNativeDiffModel } from './panel-logic.ts';
import { setupVessel } from './vessel-panel.ts';
import { setupHome } from './home.ts';
import {
  approveConfirmPlan,
  confirmModalState,
  confirmModalStep,
  type ApproveConfirmPlan,
} from './home-logic.ts';

const DIFF_PADDING_Y = 8;
const DIFF_OVERSCAN = 16;

interface DiffCache {
  source: string;
  hash: string;
  totalLines: number;
  start: number;
  lines: DiffLine[];
  legacyLines: string[] | null;
}

const el = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
const button = (id: string) => el<HTMLButtonElement>(id);
const dialog = (id: string) => el<HTMLDialogElement>(id);
const input = (id: string) => el<HTMLInputElement>(id);
const app = el('app');
setupPaneLayout(app.querySelector<HTMLElement>('.workspace')!);
const diffEl = el('git-diff');
const diffTopSpacer = document.createElement('span');
diffTopSpacer.className = 'diff-spacer';
diffTopSpacer.setAttribute('aria-hidden', 'true');
const diffBottomSpacer = document.createElement('span');
diffBottomSpacer.className = 'diff-spacer';
diffBottomSpacer.setAttribute('aria-hidden', 'true');
const diffNodes: HTMLSpanElement[] = [];
const diffNavigation = setupDiffNavigation((line) => {
  diffEl.scrollTop = line * DIFF_LINE_HEIGHT;
  onDiffScroll();
});
const native = isTauri();
const home = setupHome({
  native,
  confirm: (action, target, scope) => confirm(action, target, scope, false, ''),
  showWorkbench: () => switchView('workbench'),
  openProject: (path, branch) => {
    const suite = () => discovery?.repos.find(item => item.path === path)?.suite;
    applyProjectSelection(path, branch, suite() ?? 'cargo', true);
    const selected = project;
    switchView('workbench');
    button('context-project').focus();
    void refreshDiscovery().then(() => {
      const detected = suite();
      if (project === selected && detected && project.suite !== detected) applyProjectSelection(path, branch, detected, true);
    });
  },
  discoveredRepos: () => discovery?.repos ?? [],
});
const sessions = new Map<number, TerminalState>();
const pane = new TerminalPane(el('terminal'), report);
let selectedSkill = '';
const prompt = el<HTMLTextAreaElement>('prompt');
const skillMenu = el('skill-menu');
const skillList = el('skill-options');
const skillHandles = new Map<string, string[]>();
const skillLoading = new Set<string>();
let skillCatalogRevision = 0;
let skillIndex = -1;
let skillCandidates: string[] = [];
let active: number | undefined;
let activeRunner: string | undefined;
let expanded = true;
let generation = Math.floor(performance.timeOrigin * 1024);
let pendingIntent: number | undefined;
let diffGeneration = 0;
let diffWindowSupported = false;
let diffWindowUnsupported = false;
let diffScrollRaf = 0;
let diffScrollFetch: Promise<void> | undefined;
let diffCache: DiffCache | undefined;
let diffPaintedKey = '';
let legacyDiffRaw: string | undefined;
let legacyDiffSeq = 0;
let toastTimer: ReturnType<typeof setTimeout>;
let project = { repo: '', branch: 'main', partner: 'codex' as Partner, suite: 'cargo' as Suite, scopes: [] as string[] };
let userPickedRepo = false;
let discovery: HostDiscovery | undefined;
let discoveryGeneration = 0;
let snapshot: Snapshot | undefined;
let rows = '';
let pendingLocal = 0;
let pendingVessel = 0;
let localModelUrl: string | null = null;
let localModelName: string | null = null;
let vesselState: { connected: boolean; projects: string[]; hasMemberToken: boolean } = { connected: false, projects: [], hasMemberToken: false };
let syncToolSummary: () => Promise<void> = async () => {};
let syncToolSummaryExpanded: (isExpanded: boolean) => void = () => {};
const results = new Map<number, TestView>();
const shareable = new Set<number>();
const verifying = new Set<number>();

function report(message: unknown) {
  const toast = el('toast');
  toast.textContent = String(message);
  delete toast.dataset.leaving;
  toast.hidden = false;
  clearTimeout(toastTimer);
  // 先滑出再隐藏；期间来了新消息就取消收束。
  toastTimer = setTimeout(() => {
    toast.dataset.leaving = 'true';
    toastTimer = setTimeout(() => { toast.hidden = true; delete toast.dataset.leaving; }, 200);
  }, 6500);
}

function brain(text: string, busy = false) {
  const status = el('brain-state');
  status.textContent = text;
  status.dataset.busy = String(busy);
}

/** 重建列表时按稳定行键保住键盘焦点，避免前序行移除后回车选错终端会话。 */
function replaceRows(list: HTMLElement, rows: HTMLElement[]) {
  const activeElement = document.activeElement;
  const focused = activeElement instanceof HTMLElement && list.contains(activeElement)
    ? activeElement.dataset.rowKey : undefined;
  list.replaceChildren(...rows);
  const target = restoredFocusKey(rows.map((row) => row.dataset.rowKey ?? ''), focused);
  if (target) rows.find((row) => row.dataset.rowKey === target)?.focus();
}

function render() {
  const current = active === undefined ? undefined : sessions.get(active);
  const live = [...sessions.values()].filter((session) => session.state !== 'exited');
  const remote = snapshot?.slots.filter((slot) => slot.id !== 'cage' && ['running', 'checking', 'stopping'].includes(slot.phase)) ?? [];
  const selected = snapshot?.slots.find((slot) => slot.id === activeRunner);
  const pending = live.filter((session) => session.state === 'waiting_approval').length + pendingLocal + pendingVessel;
  el('connection').dataset.online = String(native);
  const connection = el('connection').querySelector('span')!;
  const status = statusLine(native, live.length + remote.length, pending);
  if (connection.textContent !== status) connection.textContent = status;
  el('connection').title = status;
  el('connection').dataset.pending = String(pending > 0);
  el('state').dataset.state = current?.state ?? (selected?.phase === 'running' ? 'running' : selected?.phase === 'frozen' ? 'waiting_approval' : 'exited');
  el('state').textContent = current ? stateNames[current.state] : selected ? phaseName[selected.phase] : '待机';
  button('stop').disabled = (!current || current.state === 'exited') && !remote.some((slot) => slot.id === activeRunner);
  button('stop-all').disabled = live.length === 0 && remote.length === 0 && !snapshot?.slots.some((slot) => slot.id === 'cage' && slot.phase === 'checking');
  button('verify').disabled = active === undefined || current?.state !== 'exited' || verifying.has(active);
  syncVerifyPrimary();
  el('pending-count').textContent = String(pendingLocal + pendingVessel);
  el('inbox-section').dataset.hasPending = String(pendingLocal + pendingVessel > 0);
  el('terminal-empty').hidden = active !== undefined || !expanded;
  pane.show(expanded && active !== undefined);
  el('terminal').hidden = !expanded || active === undefined;
  button('toggle-terminal').setAttribute('aria-expanded', String(expanded));
  syncToolSummaryExpanded(expanded);
  el('worktrees').querySelectorAll<HTMLButtonElement>('button[data-row-key^="session:"]').forEach((row) => {
    const id = Number(row.dataset.rowKey?.slice('session:'.length));
    const state = sessions.get(id)?.state;
    row.setAttribute('aria-pressed', String(id === active));
    const presence = row.querySelector<HTMLElement>('.agent-presence')!;
    presence.dataset.state = state ?? 'idle';
    const label = state ? stateNames[state] : '待机';
    if (presence.textContent !== label) presence.textContent = label;
  });
  el('prisoners').querySelectorAll<HTMLButtonElement>('button[data-row-key]').forEach((row) => {
    const slot = snapshot?.slots.find((item) => row.dataset.rowKey === 'slot:' + item.id);
    row.setAttribute('aria-pressed', String(Boolean(slot && (slot.id === activeRunner || slot.terminal === active))));
  });
}

// 差异审阅抽屉后端 IPC 随独立 S4 接入；本切片保持 #diff-review-bar 隐藏且零后端调用。

function selectTerminal(id: number, pointer = false) {
  active = id;
  activeRunner = undefined;
  expanded = true;
  pane.select(id);
  showProof(results.get(id), verifying.has(id));
  render();
  if (pointer) pane.focus();
  if (native && !document.hidden) {
    void refreshDiff(false).catch(() => {});
    void syncToolSummary();
  }
}

function repoDisplayName(repoPath: string): string {
  const clean = repoPath.replace(/[\\/]+$/, '');
  return clean.split(/[\\/]/).at(-1) || clean || '未选择';
}

function applyProjectSelection(repo: string, branch: string, suite: Suite, manual: boolean) {
  const changed = project.repo !== repo || project.branch !== branch || project.suite !== suite;
  project = {
    ...project,
    repo: repo.trim(),
    branch: branch.trim() || 'main',
    suite,
  };
  if (manual) userPickedRepo = true;
  renderContext();
  renderProjectList();
  if (native && project.repo && (changed || !diffCache)) {
    void refreshDiff(false).catch(() => {});
    void syncToolSummary();
  }
}

function renderContext() {
  const name = project.repo ? repoDisplayName(project.repo) : '未选择';
  el('context-project-value').textContent = name;
  el('context-project').title = project.repo || '点击切换项目或编辑本机设置';
  el('context-branch').textContent = project.branch || 'main';
  el('context-suite').textContent = project.suite;
  const nameEl = el('project-name');
  nameEl.textContent = project.repo || '选择本机项目后开始工作';
  nameEl.title = project.repo || '';
  const chip = button('skill-chip');
  chip.textContent = selectedSkill || '@skill +';
  chip.title = selectedSkill ? '编辑 Skill；按 Delete 移除' : '插入 @ 选择 Skill';
  button('skill-remove').hidden = !selectedSkill;
}

function renderProjectList() {
  const list = el('project-list');
  const repos = discovery?.repos ?? [];
  const items: HTMLElement[] = [];
  const usedPaths = new Set<string>();

  for (const projectId of vesselState.connected ? vesselState.projects : []) {
    const path = home.projects.boundPath(projectId);
    const matched = repos.find(repo => repo.path === path);
    if (matched) usedPaths.add(matched.path);
    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'project-item';
    row.dataset.rowKey = `vessel:${projectId}`;
    const isSelected = Boolean(matched && project.repo === matched.path);
    row.setAttribute('aria-pressed', String(isSelected));
    const title = document.createElement('strong');
    title.textContent = projectId;
    const tag = document.createElement('span');
    tag.className = 'project-tag';
    tag.textContent = '舰艇';
    const meta = document.createElement('small');
    meta.textContent = matched ? `${matched.branch} / ${matched.suite}` : '前往「舰艇项目」拉取或更新';
    row.append(title, tag, meta);
    row.title = matched ? matched.path : projectId;
    row.onclick = () => {
      if (matched) {
        applyProjectSelection(matched.path, matched.branch, matched.suite, true);
      } else {
        switchView('home');
        home.showProjects(projectId);
      }
    };
    items.push(row);
  }

  for (const repo of repos) {
    if (usedPaths.has(repo.path)) continue;
    const row = document.createElement('button');
    row.type = 'button';
    row.className = 'project-item';
    row.dataset.rowKey = `repo:${repo.path}`;
    row.setAttribute('aria-pressed', String(project.repo === repo.path));
    const title = document.createElement('strong');
    title.textContent = repo.name;
    const tag = document.createElement('span');
    tag.className = 'muted';
    tag.textContent = repo.suite;
    const meta = document.createElement('small');
    meta.textContent = repo.branch;
    row.append(title, tag, meta);
    row.title = repo.path;
    row.onclick = () => {
      applyProjectSelection(repo.path, repo.branch, repo.suite, true);
    };
    items.push(row);
  }

  if (!items.length) {
    const empty = document.createElement('p');
    empty.className = 'muted project-empty';
    empty.textContent = native ? '未扫描到公开仓库，可在「本机设置」指定目录。' : '浏览器预览模式，无本机仓库。';
    list.replaceChildren(empty);
    return;
  }
  replaceRows(list, items);
}

function renderDiscovery() {
  const orcaStatus = el('orca-status');
  const orcaHint = el('orca-path-hint');
  const orcaGuide = el('orca-install-guide');
  const cageState = el('cage-probe-state');
  if (!discovery) {
    orcaStatus.textContent = native ? 'Orca 检测中' : '仅桌面端';
    orcaStatus.dataset.state = 'idle';
    orcaHint.textContent = native ? '自动探测' : '离线预览';
    orcaGuide.hidden = true;
    cageState.textContent = '可选';
  } else {
    orcaStatus.textContent = discovery.orca.installed ? 'Orca 就绪' : '未装 Orca';
    orcaStatus.dataset.state = discovery.orca.installed ? 'ok' : 'waiting_approval';
    if (discovery.orca.path) {
      const cleanPath = discovery.orca.path.replace(/[\\/]+$/, '');
      const base = repoDisplayName(cleanPath);
      const parent = cleanPath.slice(0, Math.max(0, cleanPath.length - base.length)).replace(/[\\/]+$/, '');
      orcaHint.textContent = /^orca(?:\.exe|\.cmd)?$/i.test(base) ? (parent || 'CLI 已就绪') : base;
    } else {
      orcaHint.textContent = '需安装';
    }
    orcaHint.title = discovery.orca.path ?? discovery.orca.install_url;
    orcaGuide.hidden = discovery.orca.installed;
    cageState.textContent = !discovery.cage.installed
      ? '可选未装'
      : discovery.cage.lock_present ? '已就绪' : '缺个人锁';
  }
  const repoDatalist = document.getElementById('discovered-repos');
  if (repoDatalist) {
    repoDatalist.replaceChildren(...(discovery?.repos ?? []).map((repo) => {
      const option = document.createElement('option');
      option.value = repo.path;
      option.label = `${repo.name} (${repo.branch} / ${repo.suite})`;
      return option;
    }));
  }
  renderProjectList();
}

async function refreshDiscovery() {
  if (!native) {
    renderDiscovery();
    return;
  }
  const ticket = ++discoveryGeneration;
  try {
    const extra_roots = project.repo ? [project.repo] : [];
    const result = await invoke<HostDiscovery>('host_auto_discover', { extra_roots });
    if (ticket !== discoveryGeneration) return;
    discovery = result;
    renderDiscovery();
    const first = result.repos[0];
    if (first && !userPickedRepo && !project.repo) applyProjectSelection(first.path, first.branch, first.suite, false);
  } catch {
    if (ticket === discoveryGeneration) renderDiscovery();
  }
}

function closeSkills() {
  skillMenu.hidden = true;
  skillIndex = -1;
  prompt.removeAttribute('aria-activedescendant');
}

function removeSkill() {
  selectedSkill = '';
  cancelSuggestion();
  closeSkills();
  renderContext();
  prompt.focus();
}

function selectSkill(index: number) {
  skillIndex = index;
  Array.from(skillList.children).forEach((option, i) => option.setAttribute('aria-selected', String(i === index)));
  if (index >= 0) prompt.setAttribute('aria-activedescendant', 'skill-option-' + index);
  else prompt.removeAttribute('aria-activedescendant');
}

function acceptSkill(value: string) {
  const match = skillMention(prompt.value, prompt.selectionStart, prompt.selectionEnd);
  if (!match) return;
  selectedSkill = value;
  const gap = prompt.value[match.start - 1] === ' ' && prompt.value[match.end] === ' ' ? 1 : 0;
  prompt.setRangeText('', match.start - gap, match.end, 'end');
  cancelSuggestion();
  closeSkills();
  renderContext();
}

function selectedCatalogProject() {
  const chosenProject = el<HTMLSelectElement>('catalog-project').value;
  return vesselState.connected
    ? (vesselState.projects.includes(chosenProject) ? chosenProject : vesselState.projects.length === 1 ? vesselState.projects[0] : '')
    : '';
}

async function prefetchSkills(catalogProject: string) {
  if (catalogProject && !skillHandles.has(catalogProject) && !skillLoading.has(catalogProject)) {
    skillLoading.add(catalogProject);
    const revision = skillCatalogRevision;
    await invoke<{ skills?: { id?: string }[] }>('vessel_catalog', { kind: 'skills', project: catalogProject, query: '' })
      .then((data) => {
        if (revision === skillCatalogRevision) skillHandles.set(catalogProject, Array.isArray(data?.skills)
          ? data.skills.flatMap((entry) => typeof entry?.id === 'string' ? [entry.id] : []) : []);
      })
      .catch(() => { if (revision === skillCatalogRevision) skillHandles.set(catalogProject, []); })
      .finally(() => {
        skillLoading.delete(catalogProject);
        if (!skillMenu.hidden) suggestSkills();
      });
  }
}

function suggestSkills() {
  if (document.activeElement !== prompt) return;
  const match = skillMention(prompt.value, prompt.selectionStart, prompt.selectionEnd);
  if (!match) { closeSkills(); return; }
  const catalogProject = selectedCatalogProject();
  void prefetchSkills(catalogProject);
  skillCandidates = skillOptions(match.query, [selectedSkill, ...(skillHandles.get(catalogProject) ?? [])]);
  skillList.replaceChildren(...skillCandidates.map((value, index) => {
    const option = document.createElement('li');
    option.id = 'skill-option-' + index;
    option.textContent = value;
    option.setAttribute('role', 'option');
    option.onpointerdown = (event) => event.preventDefault();
    option.onclick = () => acceptSkill(value);
    return option;
  }));
  selectSkill(-1);
  el('skill-hint').textContent = skillCandidates.length ? '↑ / ↓ 选择 · Enter / Tab 添加 · Esc 关闭'
    : skillLoading.has(catalogProject) ? '正在读取项目 Skill…' : '输入 Skill 名称，再按 ↓ 选择。';
  skillMenu.hidden = false;
}

function present(dialogId: string): Promise<boolean> {
  const modal = dialog(dialogId);
  if (modal.open) return Promise.resolve(false);
  const opener = document.activeElement;
  modal.setAttribute('aria-modal', 'true');
  const controls = () => [...modal.querySelectorAll<HTMLElement>('button, input, select, textarea, a[href], summary, [tabindex]')]
    .filter((element) => element.tabIndex >= 0 && !element.matches(':disabled') &&
      element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden');
  const wrapFocus = (event: KeyboardEvent) => {
    if (event.key !== 'Tab') return;
    const available = controls();
    const focused = document.activeElement;
    const boundary = event.shiftKey ? available.at(0) : available.at(-1);
    if (!(focused instanceof HTMLElement) || !available.includes(focused) || focused === boundary) {
      event.preventDefault();
      (event.shiftKey ? available.at(-1) : available.at(0))?.focus();
    }
  };
  modal.returnValue = '';
  return new Promise((resolve) => {
    const listeners = new AbortController();
    const { signal } = listeners;
    const finish = (value: string) => {
      listeners.abort();
      if (modal.open) modal.close(value);
      const next = document.activeElement?.closest('dialog[open]');
      if (opener instanceof HTMLElement && opener.isConnected && !opener.matches(':disabled') &&
          (!next || next.contains(opener))) opener.focus({ preventScroll: true });
      resolve(value === 'confirm');
    };
    modal.addEventListener('keydown', wrapFocus, { signal });
    modal.addEventListener('click', (event) => {
      if (event.target instanceof Element && event.target.closest('button[data-dialog-dismiss]')) finish('cancel');
    }, { signal });
    modal.addEventListener('submit', (event) => {
      event.preventDefault();
      const control = event.submitter;
      finish(control instanceof HTMLButtonElement && controls().includes(control) ? control.value : '');
    }, { signal });
    modal.addEventListener('cancel', (event) => { event.preventDefault(); finish(''); }, { signal });
    modal.addEventListener('close', () => { if (!modal.open) finish(modal.returnValue); }, { signal });
    modal.showModal();
    if (document.activeElement?.matches('.dialog-dismiss')) {
      controls().find((control) => !control.matches('[data-dialog-dismiss]'))?.focus({ preventScroll: true });
    }
    if (dialogId === 'approval') modal.querySelector<HTMLButtonElement>('button[value=cancel]')?.focus({ preventScroll: true });
  });
}

function confirm(action: string, target: string, scope: string, readOnly = false, callWorkId?: string) {
  if (dialog('approval').open) return Promise.resolve(false);
  el('approval-title').textContent = '人工确认';
  el('approval-action').textContent = action;
  el('approval-target').textContent = target;
  el('approval-scope').textContent = scope;
  const errEl = el('approval-error');
  errEl.hidden = true;
  errEl.textContent = '';
  const altBtn = button('approve-alternate');
  altBtn.hidden = true;
  altBtn.disabled = false;
  const approveBtn = button('approve-button');
  approveBtn.hidden = readOnly;
  approveBtn.disabled = false;
  approveBtn.textContent = '确认';
  const cancelBtn = dialog('approval').querySelector<HTMLButtonElement>('button[value=cancel]')!;
  cancelBtn.disabled = false;
  cancelBtn.textContent = readOnly ? '关闭' : '取消';
  const workId = callWorkId ?? snapshot?.worktrees.find((tree) => tree.session === active)?.id;
  const link = button('approval-calls');
  const related = Boolean(workId && isValidWorkId(workId)) && (!dialog('calls-dialog').open || readOnly);
  link.hidden = !related;
  link.textContent = readOnly ? '返回 Calls 此条记录' : '取消并查看相关 Calls';
  let navigate = false;
  link.onclick = related ? () => { navigate = !readOnly; dialog('approval').close('cancel'); } : null;
  return present('approval').then((approved) => {
    link.onclick = null;
    if (navigate) callsPanel.open(undefined,workId);
    return approved;
  });
}

function confirmApprovalPlan(
  plan: ApproveConfirmPlan,
  handlers: { primary: () => Promise<void>; alternate?: () => Promise<void> },
): Promise<'primary' | 'alternate' | 'cancelled'> {
  const modal = dialog('approval');
  if (modal.open) return Promise.resolve('cancelled');
  const opener = document.activeElement;
  el('approval-title').textContent = plan.title;
  el('approval-action').textContent = plan.okLabel;
  el('approval-target').textContent = plan.meta || '当前工作树';
  el('approval-scope').textContent = plan.desc;
  const errEl = el('approval-error');
  errEl.hidden = true;
  errEl.textContent = '';
  button('approval-calls').hidden = true;
  const cancelBtn = modal.querySelector<HTMLButtonElement>('button[value=cancel]')!;
  cancelBtn.textContent = plan.cancelLabel;
  const altBtn = button('approve-alternate');
  altBtn.hidden = !plan.alternateLabel;
  altBtn.textContent = plan.alternateLabel ?? '';
  const okBtn = button('approve-button');
  okBtn.hidden = false;
  okBtn.textContent = plan.okLabel;

  let modalState = confirmModalStep(confirmModalState(), { type: 'open' }).state;
  const syncLocked = (locked: boolean) => {
    cancelBtn.disabled = locked;
    altBtn.disabled = locked;
    okBtn.disabled = locked;
    okBtn.textContent = locked && modalState.activeAction === 'primary' ? '执行中…' : plan.okLabel;
    altBtn.textContent = locked && modalState.activeAction === 'alternate' ? '执行中…' : (plan.alternateLabel ?? '');
  };
  syncLocked(false);

  return new Promise((resolve) => {
    const listeners = new AbortController();
    const { signal } = listeners;
    let settled = false;
    const finish = (outcome: 'primary' | 'alternate' | 'cancelled') => {
      if (settled) return;
      settled = true;
      listeners.abort();
      if (modal.open) modal.close(outcome);
      if (opener instanceof HTMLElement && opener.isConnected && !opener.matches(':disabled')) {
        opener.focus({ preventScroll: true });
      }
      resolve(outcome);
    };

    modal.addEventListener('cancel', (event) => {
      const step = confirmModalStep(modalState, { type: 'escape' });
      event.preventDefault();
      if (!step.blocked) {
        modalState = step.state;
        finish('cancelled');
      }
    }, { signal });

    modal.addEventListener('keydown', (event) => {
      if (event.key !== 'Escape') return;
      const step = confirmModalStep(modalState, { type: 'escape' });
      if (step.preventDefault) event.preventDefault();
    }, { signal });

    modal.addEventListener('submit', (event) => {
      event.preventDefault();
      const submitter = event.submitter;
      const val = submitter instanceof HTMLButtonElement ? submitter.value : 'cancel';
      if (val === 'cancel') {
        const step = confirmModalStep(modalState, { type: 'cancel' });
        if (!step.blocked) {
          modalState = step.state;
          finish('cancelled');
        }
        return;
      }
      const action: 'primary' | 'alternate' = val === 'alternate' && handlers.alternate ? 'alternate' : 'primary';
      const step = confirmModalStep(modalState, { type: 'start', action });
      if (step.blocked) return;
      modalState = step.state;
      errEl.hidden = true;
      errEl.textContent = '';
      syncLocked(step.controlsLocked);
      const runner = action === 'alternate' ? handlers.alternate! : handlers.primary;
      void runner().then(
        () => {
          modalState = confirmModalStep(modalState, { type: 'succeed' }).state;
          syncLocked(false);
          finish(action);
        },
        (error: unknown) => {
          const failed = confirmModalStep(modalState, { type: 'fail', error: String(error) });
          modalState = failed.state;
          syncLocked(failed.controlsLocked);
          errEl.textContent = modalState.error;
          errEl.hidden = !modalState.error;
        },
      );
    }, { signal });

    modal.addEventListener('close', () => {
      if (settled) return;
      const step = confirmModalStep(modalState, { type: 'close' });
      if (!step.blocked) {
        modalState = step.state;
        finish('cancelled');
      }
    }, { signal });

    modal.showModal();
    cancelBtn.focus({ preventScroll: true });
  });
}

async function settings() {
  input('repo').value = project.repo;
  input('branch').value = project.branch;
  el<HTMLSelectElement>('partner').value = project.partner;
  el<HTMLSelectElement>('suite').value = project.suite;
  input('scopes').value = project.scopes.join(', ');
  const mcpEndpoint = el('mcp-endpoint');
  const mcpCopy = button('mcp-copy-config');
  const mcpStatus = el('mcp-copy-status');
  mcpStatus.textContent = '';
  mcpStatus.dataset.state = '';
  mcpCopy.disabled = !native;
  if (native) {
    mcpEndpoint.textContent = '正在读取回环端点…';
    void invoke<{ address: string }>('local_control')
      .then((control) => {
        if (dialog('preferences').open) mcpEndpoint.textContent = `http://${control.address}/mcp`;
      })
      .catch(() => {
        if (dialog('preferences').open) mcpEndpoint.textContent = '本机回环端点暂不可用';
      });
  } else {
    mcpEndpoint.textContent = '仅桌面端本机回环可用';
  }
  mcpCopy.onclick = () => {
    void (async () => {
      if (!native) return;
      try {
        const control = await invoke<{ address: string; token: string }>('local_control');
        const payload = buildMcpClientConfig(control.address, control.token);
        await navigator.clipboard.writeText(payload);
        mcpStatus.dataset.state = 'ok';
        mcpStatus.textContent = '已复制 MCP 配置 JSON 到剪贴板（含本机会话凭证，界面不回显）。';
      } catch {
        mcpStatus.dataset.state = 'error';
        mcpStatus.textContent = '无法写入剪贴板，请检查本机剪贴板权限。';
      }
    })();
  };
  if (!(await present('preferences'))) return false;
  const nextRepo = input('repo').value.trim();
  const nextBranch = input('branch').value.trim() || 'main';
  const nextSuite = el<HTMLSelectElement>('suite').value as Suite;
  project = {
    repo: nextRepo,
    branch: nextBranch,
    partner: el<HTMLSelectElement>('partner').value as Partner,
    suite: nextSuite,
    scopes: input('scopes').value.split(',').map((scope) => scope.trim()).filter(Boolean),
  };
  if (nextRepo) userPickedRepo = true;
  renderContext();
  renderProjectList();
  if (native && project.repo) {
    void refreshDiff(false).catch(() => {});
    void syncToolSummary();
    void refreshDiscovery();
  }
  return Boolean(project.repo);
}

async function run(intent: Exclude<Intent, 'manual'>) {
  cancelSuggestion();
  brain('本机快捷操作');
  if (!project.repo && active === undefined && !(await settings())) return;
  if (!native) { report('请在舰桥桌面应用内执行本机操作。'); return; }
  if (intent === 'git_diff') {
    await refreshDiff(true);
    return;
  }
  if (!project.repo && !(await settings())) return;
  const cage = intent === 'cage' ? await fixedConfig(true) : undefined;
  if (intent === 'cage' && !cage) return;
  const accepted = await confirm(intents[intent], project.repo, `${project.branch} · 本机工作分支`);
  if (!accepted) return;
  const draft = [
    prompt.value.trim(),
    project.branch ? `REF ${project.branch}` : '',
    selectedSkill ? `SKILL ${selectedSkill}` : '',
  ].filter(Boolean).join('\n');
  const common = { repo: project.repo, base: project.branch, prompt: draft, suite: project.suite };
  if (cage) {
    report('正在核验基准提交与固定出口');
    selectTerminal(await invoke<number>('cage_start', { request: { ...common, fixed: cage.fixed, exclusive: cage.exclusive } }));
  } else {
    acceptWorktrees(await invoke<Worktree[]>('orca_start', { request: { ...common, partner: project.partner, scopes: project.scopes } }));
  }
  await refreshSnapshot();
}

function cancelSuggestion() {
  const ticket = pendingIntent;
  pendingIntent = undefined;
  if (ticket === undefined) return;
  brain('请选择下方快捷动作');
  if (native) void invoke('cancel_intent', { ticket }).catch(report);
}

function acceptWorktrees(trees: Worktree[]) {
  const first = trees[0];
  if (!first) return;
  selectTerminal(first.session);
  report(trees.length === 2 ? '两个独立工作树已就绪' : '本机工作树已就绪');
}

async function fixedConfig(cage: boolean) {
  el('cage-exclusive-label').hidden = !cage;
  el('cell-provider-label').hidden = cage;
  input('cage-exclusive').checked = false;
  const hint = el('fixed-egress-hint');
  const fillButton = button('fixed-egress-fill');
  hint.textContent = '';
  fillButton.disabled = !native;
  const fillEgress = async (forceOverwrite: boolean) => {
    if (!native) return;
    if (forceOverwrite) fillButton.disabled = true;
    hint.textContent = '正在读取当前出口…';
    try {
      const detected = await readCurrentEgress(netPanel.proxyPort());
      const next = egressPrefillValues(input('fixed-ip').value, input('fixed-asn').value, detected, forceOverwrite);
      if (dialog('cage-config').open) {
        if (next.applied) {
          input('fixed-ip').value = next.ip;
          input('fixed-asn').value = next.asn;
          hint.textContent = `已读取当前出口：${detected.ip} · AS${detected.asn}${detected.country ? ` (${detected.country})` : ''}`;
        } else {
          hint.textContent = `检测到 ${detected.ip} · AS${detected.asn}（保留已填值）`;
        }
      }
    } catch (error) {
      if (dialog('cage-config').open) {
        hint.textContent = forceOverwrite ? String(error) : '未自动读到出口，可点击读取或手动填写';
      }
    } finally {
      if (forceOverwrite) {
        fillButton.disabled = false;
        if (dialog('cage-config').open && document.activeElement === document.body) fillButton.focus();
      }
    }
  };
  fillButton.onclick = () => { void fillEgress(true); };
  if (native && !input('fixed-ip').value.trim() && !input('fixed-asn').value.trim()) {
    void fillEgress(false);
  }
  if (!(await present('cage-config'))) return;
  return {
    fixed: { ip: input('fixed-ip').value.trim(), asn: Number(input('fixed-asn').value) },
    exclusive: input('cage-exclusive').checked,
    provider: el<HTMLSelectElement>('cell-provider').value as Provider,
  };
}

async function pair() {
  if (!native) { report('请在舰桥桌面应用内接入看守。'); return; }
  const config = await fixedConfig(false);
  if (!config) return;
  const control = await invoke<{ address: string }>('local_control');
  const code = await invoke<string>('runner_code', { provider: config.provider, fixed: config.fixed });
  el('pair-code').textContent = code;
  el('pair-address').textContent = `http://${control.address}`;
  el('pair-expiry').textContent = '10 秒内有效';
  const expiry = setTimeout(() => {
    el('pair-code').textContent = '';
    el('pair-expiry').textContent = '入监码已过期';
  }, 10000);
  await present('pairing');
  clearTimeout(expiry);
  el('pair-code').textContent = '';
}

function agentRow(rowKey: string, title: string, detail: string, highlighted: boolean, status: string, cage: boolean, click: (event: MouseEvent) => void) {
  const row = document.createElement('button');
  row.type = 'button';
  row.className = 'agent';
  row.dataset.rowKey = rowKey;
  row.setAttribute('aria-pressed', String(highlighted));
  const portrait = document.createElement('span');
  portrait.className = `portrait pixel${cage ? ' cage' : ''}`;
  portrait.setAttribute('aria-hidden', 'true');
  const name = document.createElement('strong');
  const metadata = document.createElement('small');
  name.textContent = title;
  metadata.textContent = detail;
  const light = document.createElement('span');
  light.className = 'agent-presence';
  light.dataset.state = status || 'idle';
  light.textContent = status === 'waiting_approval' ? '待确认' : status === 'checking' ? '核验中'
    : status === 'stopping' ? '停机中' : status === 'running' ? '运行中' : '待机';
  row.append(portrait, name, light, metadata);
  row.title = detail;
  row.onclick = click;
  return row;
}

function goldCard(label: string, action: () => void) {
  const card = document.createElement('button');
  card.className = 'gold-card';
  card.type = 'button';
  card.textContent = label;
  card.onclick = action;
  return card;
}

async function selectRunner(slot: Slot) {
  if (slot.terminal !== null) { selectTerminal(slot.terminal); return; }
  active = undefined;
  activeRunner = slot.id;
  pane.select();
  showProof(undefined);
  render();
  if (slot.id === 'cage' || !['standby', 'frozen'].includes(slot.phase)) return;
  if (!project.repo && !(await settings())) return;
  if (await confirm('启动隔离看守', slot.id, `${providerName[slot.provider]} · 无 Git 远端的共享工作树：${project.repo}`)) {
    await invoke('runner_start', { id: slot.id, repo: project.repo, reference: project.branch, suite: project.suite });
    await refreshSnapshot();
  }
}

async function refreshSnapshot() {
  snapshot = await invoke<Snapshot>('desktop_snapshot');
  const next = JSON.stringify([snapshot, active, activeRunner, [...sessions.values()]]);
  if (next === rows) return;
  rows = next;
  const local = el('local-cards');
  local.replaceChildren();
  const egressAlerts = snapshot.slots.filter((slot) => slot.phase === 'frozen' && slot.reason);
  for (const slot of egressAlerts) {
    local.append(goldCard(`${slot.id}：固定出口 / 会话暂停`, () => {
      void confirm('确认 Claude 停机状态', slot.id, slot.reason ?? phaseName.frozen);
    }));
  }
  if (snapshot.handover) {
    const handover = snapshot.handover;
    local.append(goldCard(`继续交接 ${handover.work_id}`, async () => {
      try {
        if (await confirm('本机 Orca 继续交接', handover.verified_head ?? handover.base, partnerName[project.partner])) {
          acceptWorktrees(await invoke<Worktree[]>('take_handover', { partner: project.partner }));
        }
      } catch (error) { report(error); }
    }));
  } else if (snapshot.issue && egressAlerts.length === 0) {
    const issue = snapshot.issue;
    local.append(goldCard(issue, () => { void confirm('查看本机事件', 'Claude 监区', issue); }));
  }
  pendingLocal = local.childElementCount;
  const slots = snapshot.slots.filter((slot) => ['checking', 'running', 'stopping'].includes(slot.phase));
  const commercial = slots.length > 0 && slots.every((slot) => slot.provider !== 'personal');
  el('slot-count').textContent = commercial ? `${slots.length} 商业` : `${slots.length} / 1`;
  button('quota').hidden = !slots.some((slot) => slot.id === 'cage' && slot.phase === 'running');
  button('recover').hidden = !snapshot.recovery && !egressAlerts.some((slot) => slot.id === 'cage');
  if (slots.length > 0 || egressAlerts.length > 0 || snapshot.recovery) {
    el<HTMLDetailsElement>('cage-section').open = true;
  }
  button('update').hidden = !snapshot.cage?.update;
  if (snapshot.cage?.update) button('update').textContent = `Cage ${snapshot.cage.update} 可更新`;
  if (snapshot.worktrees.length) {
    replaceRows(el('worktrees'), snapshot.worktrees.map((tree) => {
      if (tree.session === 0) {
        return agentRow(`resume:${tree.id}:${tree.path}`, `续接 ${partnerName[tree.partner]}`, tree.scope ?? tree.path, false, '', false, () => {
          void (async () => {
            if (await confirm('续接已保存的工作树', tree.id, '请确认旧终端已退出。续接会在原工作树打开新终端。')) {
              acceptWorktrees(await invoke<Worktree[]>('orca_resume', { id: tree.id }));
              await refreshSnapshot();
            }
          })().catch(report);
        });
      }
      const state = sessions.get(tree.session)?.state;
      // event.detail 为 0 是键盘触发：不把焦点抢进终端。
      return agentRow(`session:${tree.session}`, partnerName[tree.partner], tree.scope ?? tree.path, active === tree.session, state ?? '', false,
        (event) => selectTerminal(tree.session, event.detail > 0));
    }));
  }
  if (snapshot.slots.length) {
    replaceRows(el('prisoners'), snapshot.slots.map((slot) =>
      agentRow(`slot:${slot.id}`, slot.id === 'cage' ? 'Cage' : slot.id, `${providerName[slot.provider]}，${phaseName[slot.phase]}`,
        (slot.terminal !== null && active === slot.terminal) || slot.id === activeRunner,
        slot.phase === 'frozen' ? 'waiting_approval' : slot.phase, true,
        () => { void selectRunner(slot).catch(report); }),
    ));
  }
  render();
}

function diffTargetKey() {
  return `${project.repo}\0${active ?? ''}`;
}

/** 仅挂载可视区 + overscan 行 <span> + 顶/底占位 spacer；只用 textContent，内容与窗口未变时不重排。 */
function mountDiffSlice(totalLines: number, start: number, slice: readonly DiffLine[], hash: string) {
  const end = start + slice.length;
  const paintKey = `${hash}\0${totalLines}\0${start}\0${end}`;
  if (paintKey === diffPaintedKey && diffEl.dataset.virtual === 'true') return;
  diffPaintedKey = paintKey;
  diffTopSpacer.style.height = `${start * DIFF_LINE_HEIGHT}px`;
  diffBottomSpacer.style.height = `${Math.max(0, totalLines - end) * DIFF_LINE_HEIGHT}px`;
  if (diffEl.dataset.virtual !== 'true') {
    diffEl.replaceChildren(diffTopSpacer, ...diffNodes, diffBottomSpacer);
    diffEl.dataset.virtual = 'true';
  }
  while (diffNodes.length < slice.length) {
    const row = document.createElement('span');
    diffNodes.push(row);
    diffEl.insertBefore(row, diffBottomSpacer);
  }
  diffNodes.forEach((row, position) => {
    const item = slice[position];
    row.hidden = !item;
    if (!item) { delete row.dataset.line; return; }
    const shown = displayDiffLine(item.text);
    if (row.textContent !== shown) row.textContent = shown;
    if (row.dataset.line !== item.kind) row.dataset.line = item.kind;
  });
}

function renderDiffViewport(allowFetch = true) {
  const cache = diffCache;
  if (!cache) return;
  const scrollTop = Math.max(0, diffEl.scrollTop - DIFF_PADDING_Y);
  const range = boundedDiffRange(scrollTop, diffEl.clientHeight || 190, cache.totalLines);
  if (cache.legacyLines !== null) {
    const slice: DiffLine[] = [];
    for (let index = range.start; index < range.end; index += 1) {
      const text = cache.legacyLines[index];
      slice.push({ kind: classifyDiffLine(text), text });
    }
    mountDiffSlice(cache.totalLines, range.start, slice, cache.hash);
    return;
  }
  const cachedEnd = cache.start + cache.lines.length;
  if (range.start >= cache.start && range.end <= cachedEnd) {
    const offset = range.start - cache.start;
    mountDiffSlice(cache.totalLines, range.start, cache.lines.slice(offset, offset + (range.end - range.start)), cache.hash);
    return;
  }
  if (allowFetch && !diffScrollFetch) {
    // 同一时刻只请求一个滚动窗口；拖动时不能每帧丢弃尚未返回的响应。
    diffScrollFetch = refreshDiff(false)
      .then(onDiffScroll, () => {})
      .finally(() => { diffScrollFetch = undefined; });
  }
  const clippedStart = Math.max(range.start, cache.start);
  const clippedEnd = Math.min(range.end, cachedEnd);
  const slice = clippedEnd > clippedStart
    ? cache.lines.slice(clippedStart - cache.start, clippedEnd - cache.start)
    : [];
  mountDiffSlice(cache.totalLines, slice.length ? clippedStart : range.start, slice, cache.hash);
}

function onDiffScroll() {
  if (!diffCache || diffScrollRaf) return;
  diffScrollRaf = requestAnimationFrame(() => {
    diffScrollRaf = 0;
    renderDiffViewport(true);
  });
}

diffEl.addEventListener('scroll', onDiffScroll, { passive: true });
new ResizeObserver(() => onDiffScroll()).observe(diffEl);

async function fetchDiffWindow(repo: string, id: number | null, start: number, limit: number, force = false) {
  return requireDiffWindow(await invoke('local_git_diff_window', { repo, id, start, limit, force }), start, limit);
}

function linkDiffIndex(cache: DiffCache, repo: string, id: number | null) {
  diffNavigation.setSource({
    key: cache.source,
    hash: cache.hash,
    total: cache.totalLines,
    read: async (start, limit) => cache.legacyLines
      ? { hash: cache.hash, start, lines: cache.legacyLines.slice(start, start + limit)
        .map((text) => ({ text, kind: classifyDiffLine(text) })) }
      : fetchDiffWindow(repo, id, start, limit),
  });
}

function paintLegacyDiff(source: string, diff: string) {
  if (diffCache?.legacyLines !== null && diffCache?.source === source && diff === legacyDiffRaw) {
    renderDiffViewport(false);
    return;
  }
  legacyDiffRaw = diff;
  const lines = diff.length ? diff.replace(/\r?\n$/, '').split(/\r?\n/) : [];
  diffCache = {
    source,
    hash: `legacy:${++legacyDiffSeq}`,
    totalLines: lines.length,
    start: 0,
    lines: [],
    legacyLines: lines,
  };
  linkDiffIndex(diffCache, project.repo, active ?? null);
  renderDiffViewport(false);
}

async function refreshDiff(force = false) {
  const source = diffTargetKey();
  if (diffCache?.source !== source) {
    diffCache = undefined;
    diffNavigation.setSource();
    diffPaintedKey = '';
    legacyDiffRaw = undefined;
    diffEl.scrollTop = 0;
    diffEl.scrollLeft = 0;
    diffEl.textContent = '正在读取 Git 差异…';
    diffEl.setAttribute('aria-busy', 'true');
    delete diffEl.dataset.virtual;
  }
  const ticket = ++diffGeneration;
  try {
    await readDiffWindow(source, ticket, force);
  } catch {
    if (ticket === diffGeneration) {
      diffCache = undefined;
      diffPaintedKey = '';
      diffNavigation.setSource();
      delete diffEl.dataset.virtual;
      diffEl.textContent = 'Git 差异暂不可用';
    }
  } finally {
    if (ticket === diffGeneration) diffEl.removeAttribute('aria-busy');
  }
}

async function readDiffWindow(source: string, ticket: number, force: boolean) {
  const repo = project.repo;
  const id = active ?? null;

  if (!diffWindowUnsupported) {
    const knownTotal = diffCache?.totalLines ?? 0;
    const viewport = diffEl.dataset.virtual ? diffEl.clientHeight : 190;
    const visibleLines = Math.ceil(viewport / DIFF_LINE_HEIGHT);
    let fetchStart = 0;
    let fetchLimit = visibleLines + DIFF_OVERSCAN * 3;
    if (knownTotal > 0) {
      const range = boundedDiffRange(Math.max(0, diffEl.scrollTop - DIFF_PADDING_Y), viewport, knownTotal);
      fetchStart = Math.max(0, range.start - DIFF_OVERSCAN);
      const fetchEnd = Math.min(knownTotal, range.end + DIFF_OVERSCAN);
      fetchLimit = Math.max(1, fetchEnd - fetchStart);
    }
    try {
      let win = await fetchDiffWindow(repo, id, fetchStart, fetchLimit, force);
      if (ticket !== diffGeneration) return;
      diffWindowSupported = true;
      const clamped = boundedDiffRange(Math.max(0, diffEl.scrollTop - DIFF_PADDING_Y), viewport, win.total_lines);
      if (win.total_lines > 0 && (clamped.start < win.start || clamped.end > win.start + win.lines.length)) {
        const retryStart = Math.max(0, clamped.start - DIFF_OVERSCAN);
        const retryEnd = Math.min(win.total_lines, clamped.end + DIFF_OVERSCAN);
        win = await fetchDiffWindow(repo, id, retryStart, Math.max(1, retryEnd - retryStart));
        if (ticket !== diffGeneration) return;
      }
      diffCache = {
        source,
        hash: win.hash,
        totalLines: win.total_lines,
        start: win.start,
        lines: win.lines,
        legacyLines: null,
      };
      linkDiffIndex(diffCache, repo, id);
      renderDiffViewport(false);
      return;
    } catch {
      if (ticket !== diffGeneration) return;
    }
  }

  const diff = await invoke<unknown>('local_git_diff', { repo, id });
  if (ticket !== diffGeneration) return;
  if (typeof diff !== 'string') throw new Error('Git 差异暂不可用');
  if (!diffWindowSupported) diffWindowUnsupported = true;
  paintLegacyDiff(source, diff);
}

function syncVerifyPrimary() {
  const primary = button('verify-and-handback');
  const id = active;
  const current = id === undefined ? undefined : sessions.get(id);
  const loading = id !== undefined && verifying.has(id);
  const result = id === undefined ? undefined : results.get(id);
  const checks = proofChecks(result);
  const localPassed = checks.ancestry && checks.tests && checks.scope;
  const canHandback = id !== undefined && shareable.has(id) && localPassed && !checks.review && !loading;
  const canVerify = id !== undefined && current?.state === 'exited' && !loading;
  if (loading) {
    primary.disabled = true;
    primary.textContent = '验收运行中…';
  } else if (checks.review) {
    primary.disabled = true;
    primary.textContent = '已交回通过';
  } else if (canHandback) {
    primary.disabled = false;
    primary.textContent = '登记并交回舰艇';
  } else if (canVerify) {
    primary.disabled = false;
    primary.textContent = vesselState.connected ? '一键验收并交回' : '运行本机验收';
  } else {
    primary.disabled = true;
    primary.textContent = '一键验收并交回';
  }
}

function showProof(result?: TestView, loading = false) {
  const checks = proofChecks(result);
  for (const [name, passed] of Object.entries(checks)) {
    const lamp = el('evidence').querySelector<HTMLElement>(`[data-proof="${name}"]`)!;
    lamp.dataset.passed = String(passed);
    lamp.querySelector('.visually-hidden')!.textContent = passed ? '，已通过' : '，待验';
  }
  el('pow-count').textContent = `${Object.values(checks).filter(Boolean).length} / 4`;
  el('test-status').textContent = loading ? '运行中' : !result ? '未运行' : result.proof.exit_code === 0 ? '通过' : '未通过';
  el('test-status').dataset.state = loading ? 'running' : !result ? 'idle' : result.proof.exit_code === 0 ? 'passed' : 'failed';
  el('test-output').textContent = result?.output || (result ? `exit ${result.proof.exit_code ?? '—'}` : '等待验收证据');
  if (result && result.proof.exit_code !== 0) el<HTMLDetailsElement>('verify-details').open = true;
  const ready = active !== undefined && shareable.has(active) && checks.ancestry && checks.tests && checks.scope && !loading;
  button('request-review').disabled = !ready || checks.review;
  button('hand-back').disabled = !ready || checks.review;
  syncVerifyPrimary();
}

type View = 'home' | 'workbench' | 'terminal';

function viewOf(name: string | undefined): View {
  return name === 'terminal' || name === 'workbench' ? name : 'home';
}

function switchView(view: View) {
  app.dataset.view = view;
  app.querySelectorAll<HTMLButtonElement>('nav [data-view]').forEach((control) => {
    control.setAttribute('aria-pressed', String(control.dataset.view === view));
  });
  if (view === 'terminal') expanded = true;
  home.show(view === 'home');
  if (view === 'workbench') renderProjectList();
  render();
}

button('context-project').onclick = () => {
  const target = el('project-list').querySelector<HTMLButtonElement>('button.project-item[aria-pressed=true], button.project-item');
  if (target) target.focus();
  else void settings().catch(report);
};
const skillChip = button('skill-chip');
skillChip.onclick = () => {
  prompt.focus();
  const pos = prompt.selectionStart ?? prompt.value.length;
  if (!skillMention(prompt.value, pos, prompt.selectionEnd ?? pos)) {
    const needSpace = pos > 0 && !/\s/.test(prompt.value[pos - 1]);
    prompt.setRangeText(needSpace ? ' @' : '@', pos, prompt.selectionEnd ?? pos, 'end');
  }
  suggestSkills();
};
skillChip.onkeydown = (event) => {
  if ((event.key === 'Delete' || event.key === 'Backspace') && selectedSkill) {
    event.preventDefault();
    removeSkill();
  }
};
button('skill-remove').onclick = removeSkill;
app.querySelectorAll<HTMLButtonElement>('[data-quick]').forEach((control) => {
  control.onclick = () => { void run(control.dataset.quick as Exclude<Intent, 'manual'>).catch(report); };
});
app.querySelectorAll<HTMLButtonElement>('nav [data-view]').forEach((control) => {
  control.onclick = (event) => {
    const view = viewOf(control.dataset.view);
    switchView(view);
    if (view === 'terminal' && event.detail > 0) pane.focus();
  };
});
app.querySelector<HTMLAnchorElement>('.brand')!.onclick = (event) => {
  event.preventDefault();
  switchView('home');
};
button('settings').onclick = () => { void settings().catch(report); };
button('shortcuts').onclick = () => { void present('shortcut-dialog'); };
document.addEventListener('keydown', (event) => {
  if (event.defaultPrevented || event.isComposing || event.repeat || document.querySelector('dialog[open]')) return;
  const target = event.target;
  if (target instanceof Element && target.closest('input, textarea, select, [contenteditable], .xterm')) return;
  if (event.key === '?' && !event.altKey && !event.ctrlKey && !event.metaKey) {
    event.preventDefault();
    void present('shortcut-dialog');
  } else if (event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey) {
    if (event.code !== 'Digit1' && event.code !== 'Digit2') return;
    event.preventDefault();
    const view = event.code === 'Digit1' ? 'workbench' : 'terminal';
    switchView(view);
    app.querySelector<HTMLButtonElement>('nav [data-view="' + view + '"]')?.focus();
  }
});
button('toggle-terminal').onclick = (event) => {
  expanded = !expanded;
  render();
  if (expanded && event.detail > 0) pane.focus();
};
async function stopAgent(all: boolean) {
  const runner = activeRunner;
  const id = active;
  if (!native || (!all && runner === undefined && id === undefined)) return;
  const target = all ? '所有运行中的本机智能体' : runner ?? ('当前会话 #' + id);
  const scope = all ? '停止整个工作台的本机运行任务；不会删除工作树。' : '仅停止所选会话；不会删除工作树。';
  if (!(await confirm(all ? '全部终止' : '终止当前智能体', target, scope))) return;
  cancelSuggestion();
  if (!all && runner !== undefined) await invoke('runner_stop', { id: runner });
  else await invoke('terminal_stop', { id: all ? null : id });
  await refreshSnapshot();
}

button('stop').onclick = () => { void stopAgent(false).catch(report); };
button('stop-all').onclick = () => { void stopAgent(true).catch(report); };
prompt.oninput = (event) => {
  cancelSuggestion();
  if (!(event instanceof InputEvent && event.isComposing)) suggestSkills();
};
prompt.addEventListener('compositionend', suggestSkills);
prompt.onblur = closeSkills;
prompt.onpointerup = suggestSkills;
prompt.onkeydown = (event) => {
  if (event.isComposing) return;
  if (event.key === 'Escape' && !skillMenu.hidden) {
    event.preventDefault();
    event.stopPropagation();
    closeSkills();
  } else if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
    event.preventDefault();
    closeSkills();
    el<HTMLFormElement>('compose').requestSubmit();
  } else if (event.key === 'Backspace' && !prompt.value && selectedSkill) {
    event.preventDefault();
    if (!event.repeat) removeSkill();
  } else if (!skillMenu.hidden && !event.ctrlKey && !event.metaKey && !event.altKey) {
    const size = skillCandidates.length;
    if (size && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      event.preventDefault();
      selectSkill(skillIndex < 0 ? (event.key === 'ArrowDown' ? 0 : size - 1)
        : (skillIndex + (event.key === 'ArrowDown' ? 1 : size - 1)) % size);
    } else if (skillIndex >= 0 && (event.key === 'Enter' || (event.key === 'Tab' && !event.shiftKey))) {
      event.preventDefault();
      acceptSkill(skillCandidates[skillIndex]);
    }
  }
};
prompt.onkeyup = (event) => {
  if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key) && !event.isComposing) suggestSkills();
};
el<HTMLFormElement>('compose').onsubmit = async (event) => {
  event.preventDefault();
  cancelSuggestion();
  const ticket = ++generation;
  pendingIntent = ticket;
  brain('正在准备建议 · 可直接点快捷动作', true);
  const validModelUrl = canUseNativeDiffModel(localModelUrl) ? localModelUrl : null;
  const action = native
    ? await resolveIntent(prompt.value, (text) => invoke('classify_intent', {
      text, ticket, local_llm_url: validModelUrl, local_llm_model: validModelUrl ? localModelName : null,
    }))
    : 'manual';
  if (ticket !== pendingIntent) return;
  pendingIntent = undefined;
  if (action === 'manual') {
    brain('请直接选择左侧伙伴、agy 派活或查看差异');
  } else {
    brain(intents[action]);
    await run(action).catch(report);
  }
};

const netPanel = setupNetPanel({
  native,
  present,
  confirm,
  report,
  cageActive: () => Boolean(snapshot?.slots.some((slot) => slot.id === 'cage' && ['checking', 'running', 'stopping'].includes(slot.phase))),
});

const diffAndSummary = setupDiffAndToolSummary({
  native,
  report,
  project: () => project,
  active: () => active,
  ensureRepo: settings,
  refreshDiff,
  diffSnapshot: () => {
    const cache = diffCache;
    if (!cache || cache.source !== diffTargetKey()) return;
    const total = cache.totalLines;
    if (cache.legacyLines) return {
      total, lines: cache.legacyLines.slice(0, OFFLINE_DIFF_LIMIT).map((text) => ({ text, kind: classifyDiffLine(text) })),
    };
    const repo = project.repo;
    const id = active ?? null;
    return {
      total, lines: cache.lines,
      read: async () => {
        const window = await fetchDiffWindow(repo, id, 0, OFFLINE_DIFF_LIMIT);
        if (window.start !== 0 || window.hash !== cache.hash || diffCache?.hash !== cache.hash || cache.source !== diffTargetKey()) return;
        return window.lines;
      },
    };
  },
  openTerminal: () => {
    expanded = true;
    render();
    pane.focus();
  },
});
syncToolSummary = diffAndSummary.refreshToolSummary;
syncToolSummaryExpanded = diffAndSummary.syncExpandedLabel;

setupAgyPanel({
  native,
  present,
  confirm,
  report,
  project: () => project,
  ensureRepo: settings,
  draftPrompt: () => prompt.value.trim(),
  onWorktrees: acceptWorktrees,
  onRefresh: refreshSnapshot,
});

const handoverPanel = setupHandoverPanel({
  native,
  present,
  confirm,
  report,
  projects: () => vesselState.projects,
  connected: () => vesselState.connected,
  hasMemberToken: () => vesselState.hasMemberToken,
});

const callsPanel = setupCallsPanel({
  native,
  present,
  inspect: (item) => confirm(item.action, item.target,
    ['只读审计，不会放行或重放该操作。', item.work_id, item.detail, item.risk_flags?.join(' · ')].filter(Boolean).join('\n'), true, item.work_id ?? ''),
  projects: () => vesselState.projects,
  connected: () => vesselState.connected,
});

let vesselCatalog: ReturnType<typeof setupVessel> | undefined;
const handoverCommands = new Map<string, HandoverSummary[]>();
setupPalette(present, (query) => {
  const entries: Command[] = [];
  const add = (label: string, run: () => void, keywords?: string) => entries.push({ label, run, keywords });
  const go = (action: () => void) => { switchView('workbench'); action(); };
  add('指挥台 · 拟定指令', () => go(() => prompt.focus()), 'workbench prompt');
  add('原生终端', () => { switchView('terminal'); el('terminal').focus(); }, 'terminal');
  add('Git 差异目录', () => go(() => diffNavigation.open()), 'diff files hunk');
  add('本机网络', () => button('net-control').click(), 'network');
  add('本机设置', () => button('settings').click(), 'settings');
  add('Calls 时间线', () => callsPanel.open(), '审计');
  for (const [label,verdict] of [['正常','allow'],['拦截','block'],['需确认','confirm']] as const) {
    add('Calls · ' + label, () => callsPanel.open(verdict), verdict);
  }
  for (const id of ['catalog','handover-open'] as const) {
    if (!button(id).disabled) add(id === 'catalog' ? '智力中枢 · 知识库' : 'Handover · 交接审批', () => button(id).click(), 'KB Recall Batonbox');
  }
  for (const file of diffNavigation.files()) {
    add('Diff · ' + file.name, () => go(() => { diffNavigation.goto(file.name); diffEl.focus({ preventScroll:true }); }));
  }
  for (const tree of snapshot?.worktrees ?? []) {
    if (tree.session > 0) add('工作树 · ' + (tree.scope ?? tree.id), () => go(() => {
      selectTerminal(tree.session);
      el('worktrees').querySelector<HTMLElement>('[data-row-key="session:' + tree.session + '"]')?.focus();
    }), tree.id + ' ' + tree.partner);
  }
  const catalogProject = selectedCatalogProject();
  const handles = [selectedSkill, ...(skillHandles.get(catalogProject) ?? [])];
  if (query.startsWith('@')) handles.push(...skillOptions(query.slice(1), handles));
  for (const value of skillOptions('', handles, handles.length)) {
    add(value + ' · 选用 Skill', () => go(() => {
      selectedSkill = value;
      cancelSuggestion();
      renderContext();
      prompt.focus();
    }));
  }
  for (const repo of discovery?.repos ?? []) {
    add('项目 · ' + repo.name, () => go(() => {
      applyProjectSelection(repo.path, repo.branch, repo.suite, true);
    }), repo.branch + ' ' + repo.suite + ' ' + repo.path);
  }
  for (const [id, list] of handoverCommands) {
    if (!vesselState.connected || !vesselState.projects.includes(id)) continue;
    for (const item of list) add('Handover · ' + item.title, () => handoverPanel.open(id,item.work_id), item.work_id);
  }
  const recalled = new Map<string, { id: string; project: string; label?: string }>();
  const typed = query.trim().replace(/^recall\s+/i,'');
  for (const item of [...(vesselCatalog?.recalled() ?? []), ...handoverPanel.recallIds(),
    ...(catalogProject && isValidRecallId(typed) ? [{ id:typed,project:catalogProject }] : [])]) {
    const key = item.project + '/' + item.id;
    if (!recalled.has(key)) recalled.set(key,item);
  }
  for (const { id,project:proj,label } of recalled.values()) {
    add('Recall · ' + (label ?? id), () => vesselCatalog?.open(proj,id), id + ' ' + proj);
  }
  return entries;
}, (signal, refresh) => {
  const update = () => { if (!signal.aborted) refresh(); };
  void diffNavigation.prepare(signal).then(update);
  void prefetchSkills(selectedCatalogProject()).then(update);
  const handoverProject = selectedCatalogProject();
  if (vesselState.connected && handoverProject && vesselState.projects.includes(handoverProject)) {
    void invoke<{ handovers?: HandoverSummary[] }>('vessel_handover_list', { project:handoverProject }).then((response) => {
      if (!signal.aborted && vesselState.connected && vesselState.projects.includes(handoverProject)) {
        handoverCommands.set(handoverProject,response.handovers ?? []);
        update();
      }
    }).catch(() => {});
  }
});

if (native) {
  button('pair').onclick = () => { void pair().catch(report); };
  button('update').onclick = async () => {
    const version = snapshot?.cage?.update;
    if (version && await confirm('升级 Cage', version, '本机 Cage 安装')) {
      void invoke('cage_update', { version }).then(refreshSnapshot).catch(report);
    }
  };
  button('cage-install').onclick = async () => {
    if (await confirm('打开 Claude Cage 官方发布页', 'Claude Cage', '请在发布页选择对应系统的独立安装包')) void invoke('cage_release').catch(report);
  };
  button('recover').onclick = async () => {
    const slot = snapshot?.recovery_slot ?? null;
    if (await confirm('解除停机隔离', slot?.runner ?? '本机会话', '我已确认原 Cage 或外部看守中的 Claude 已停机')) {
      void invoke('prison_recover', { confirmedStopped: true, slot }).then(refreshSnapshot).catch(report);
    }
  };
  button('quota').onclick = async () => {
    if (await confirm('暂停并生成脱敏交接', 'Claude Cage', '只保留已验真的本机提交')) {
      void invoke('cage_quota').then(refreshSnapshot).catch(report);
    }
  };
  async function runLocalVerify(id: number, skipConfirm = false, rethrowError = false): Promise<TestView | undefined> {
    if (!skipConfirm && !(await confirm('运行锁定验收测试', '当前工作树', '本机执行已选项目的验收入口'))) return undefined;
    verifying.add(id);
    results.delete(id);
    shareable.delete(id);
    showProof(undefined, true);
    render();
    let outcome: TestView | undefined;
    try {
      outcome = await invoke<TestView>('verify_work', { id });
      results.set(id, outcome);
    } catch (error) {
      if (rethrowError) throw error;
      report(error);
    } finally {
      verifying.delete(id);
      if (active === id) showProof(results.get(id));
      render();
    }
    if (outcome) await vesselCatalog?.evidence().catch(() => {});
    return outcome;
  }

  button('verify').onclick = () => {
    const id = active;
    if (id !== undefined) void runLocalVerify(id);
  };
  button('verify-and-handback').onclick = () => {
    void (async () => {
      const id = active;
      if (id === undefined) return;
      const checks = proofChecks(results.get(id));
      const localPassed = checks.ancestry && checks.tests && checks.scope;
      const plan = approveConfirmPlan(vesselState.connected, {
        repository: project.repo,
        branch: project.branch,
      });
      let verifiedOutcome: TestView | undefined;
      const choice = await confirmApprovalPlan(plan, {
        primary: async () => {
          if (!localPassed) {
            verifiedOutcome = await runLocalVerify(id, true, true);
          }
        },
        alternate: plan.alternatePayload
          ? async () => {
              if (!localPassed) {
                await runLocalVerify(id, true, true);
              }
            }
          : undefined,
      });
      if (choice === 'cancelled' || active !== id) return;
      if (choice === 'alternate') {
        report('已完成本机验收（仅验收不发布）');
        return;
      }
      if (!plan.primaryPayload.auto_release) return;
      if (!localPassed && !verifiedOutcome) return;
      const updated = proofChecks(results.get(id));
      if (updated.ancestry && updated.tests && updated.scope && shareable.has(id) && !updated.review) {
        await vesselCatalog?.submitProof(false);
      }
    })().catch(report);
  };
  let dirtyTimer: ReturnType<typeof setTimeout> | undefined;
  let dirtyPending = false;
  let dirtyWhileHidden = false;
  const syncNow = () => {
    void refreshSnapshot().catch(() => {});
    if (active !== undefined || project.repo) {
      void refreshDiff(false).catch(() => {});
      void syncToolSummary();
    }
  };
  const scheduleSync = (markTrailing: boolean) => {
    if (document.hidden) {
      dirtyWhileHidden = true;
      return;
    }
    if (dirtyTimer !== undefined) {
      if (markTrailing || dirtyWhileHidden) dirtyPending = true;
      return;
    }
    dirtyWhileHidden = false;
    syncNow();
    dirtyTimer = setTimeout(() => {
      dirtyTimer = undefined;
      if (dirtyPending) {
        dirtyPending = false;
        scheduleSync(false);
      }
    }, 150);
  };
  void Promise.all([
    listen<TerminalState>('terminal-state', ({ payload }) => {
      updateTerminal(sessions, payload);
      render();
      if (payload.id === active) void syncToolSummary();
    }),
    listen<TerminalChunk>('terminal-output', ({ payload }) => {
      pane.push(payload);
    }).then(() => {
      pane.setEventDriven(true);
    }),
  ]).then(() => invoke<TerminalState[]>('terminal_list')).then((states) => {
    for (const state of states) updateTerminal(sessions, state);
    if (states.length) selectTerminal(states[states.length - 1].id);
  }).catch(report);
  void listen<number>('desktop-dirty', () => {
    scheduleSync(true);
  }).catch(report);
  void listen<string>('desk-notice', ({ payload }) => {
    report(payload);
    scheduleSync(true);
  }).catch(report);
  window.addEventListener('focus', () => {
    if (!document.hidden) scheduleSync(false);
  });
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden) scheduleSync(false);
  });
  window.addEventListener('online', () => {
    pane.reconnect();
    scheduleSync(true);
  });
  void refreshSnapshot().catch(report);
  void refreshDiscovery();
  setInterval(() => {
    if (!document.hidden) syncNow();
  }, 15000);
  vesselCatalog = setupVessel({
    present, confirm, report, project: () => project, active: () => active,
    discoveredRepos: (): readonly DiscoveredRepo[] => discovery?.repos ?? [],
    onModelChange: (url, model = null) => {
      if (url !== localModelUrl || model !== localModelName) cancelSuggestion();
      localModelUrl = url;
      localModelName = model ?? null;
      diffAndSummary.setModelUrl(url, localModelName);
      brain(url ? (localModelName ? `${localModelName} · 局域网建议` : '局域网小模型 · 建议就绪') : '离线规则，手动选用动作');
    },
    onInbox: (count) => { pendingVessel = count; render(); },
    onConnectionChanged: () => home.projects.sync(null),
    onVesselState: (next, view) => {
      home.projects.sync(view);
      const changed = vesselState.connected !== next.connected || vesselState.projects.join() !== next.projects.join();
      if (changed) {
        skillCatalogRevision += 1;
        skillHandles.clear();
        handoverCommands.clear();
      }
      vesselState = next;
      handoverPanel.syncVesselState(next.connected, next.projects);
      callsPanel.syncVesselState();
      renderProjectList();
      if (changed && next.connected) void refreshDiscovery();
      syncVerifyPrimary();
    },
    cageConfig: async () => {
      const config = await fixedConfig(true);
      if (!config) return;
      if (!config.exclusive) throw new Error('请确认 Cage 专用于本次工作');
      return { fixed: config.fixed, exclusive: true };
    },
    onWork: (launch) => {
      if (launch.worktrees.length) acceptWorktrees(launch.worktrees);
      else { selectTerminal(launch.terminal); report('单槽 Cage 已就绪'); }
      void refreshSnapshot().catch(report);
    },
    onProof: (id, view, allowed) => {
      if (verifying.has(id)) return;
      if (allowed) shareable.add(id); else shareable.delete(id);
      results.set(id, view);
      if (id === active) showProof(view);
    },
  });
} else {
  button('pair').onclick = () => { void pair(); };
  for (const id of ['vessel-control', 'cage-install', 'clean-control', 'clean-history', 'health-control', 'clean-settings-link', 'clean-history-link', 'handover-open', 'mcp-copy-config']) button(id).disabled = true;
  renderDiscovery();
}
renderContext();
switchView(viewOf(location.hash.slice(1)));
