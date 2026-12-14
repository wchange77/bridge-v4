// 舰桥的首页：侧栏、今天、本机、舰艇项目和右侧抽屉。只用安全的 DOM 接口。
import { invoke, listen } from './native.ts';
import type { DiscoveredRepo } from './desk.ts';
import {
  ACT_LABEL, CARD_AGENT, CUSTOM_REVIEW_PRESET, agentName, bulkPlan, badge, clock, exhausted, gates, givenRows, headline, hostOf, liveAsks, orcaState, quotaText,
  radarRows, rows, tidiedText, tidyText, askKey, runArgs, runKey,
  setupView,
  sheet, stats,
  type Act, type AskRow, type CardView, type CleanSettings, type DrawerAct, type Gate, type GivenRow, type Row, type SetupItem, type Tab,
  type TeamAsk, type Tidied, type TidyView, type Tone, type VesselView,
} from './home-logic.ts';
import type { HealthView } from './panel-logic.ts';
import { icon, knob, message, node, renderHeatmapElement } from './home-dom.ts';
import { setupDiscussion } from './home-discussion.ts';
import { setupChildren } from './home-children.ts';
import { setupArtifacts } from './home-inspection-artifacts.ts';
import { setupInspection } from './home-inspection.ts';
import { setupTransfer } from './home-transfer.ts';
import { setupPanel } from './home-panel.ts';
import { setupProjects } from './home-projects.ts';
import { setupQueue, sourceNotice, syncRows } from './home-queue.ts';
import { setupVoyage } from './companion/desk.ts';
import { previews } from './companion/tasks.ts';
import { goalFields, guardComposition, type GoalDraft, type GoalInput } from './home-compose.ts';
import { finishRequest, lookupRequest, pendingRequest, sendRequest } from './home-request.ts';
import { createOverviewSyncCoordinator } from './call-sync.ts';
import {
  buildTelemetryOverviewArgs,
  buildTelemetryViewModel,
  buildTelemetryYearArgs,
  formatHandoverCopyToast,
  parseOverviewTimeQuery,
  prepareReviewSubmit,
  readTelemetryOverview,
  telemetryPresetRange,
  type HotHandoverResponse,
  type TelemetryOverviewResponse,
  type TelemetryPreset,
} from './ui-wiring.ts';

export type HomePage = 'today' | 'local' | 'projects';

export interface HomeApi {
  native: boolean;
  confirm(action: string, target: string, scope: string): Promise<boolean>;
  /** 切到旧版工作台。 */
  showWorkbench(): void;
  openProject(path: string, branch: string): void;
  /** 本机发现的仓库：连接舰艇时按它对上各项目的本机目录。 */
  discoveredRepos(): readonly DiscoveredRepo[];
}

interface CageState { available: boolean; update: string | null }
/** undefined：还没查；null：查不到。 */
type Loaded<T> = T | null | undefined;

const UNDO_MS = 5000;
const NOTE_MS = 4500;

const PATH = {
  today: 'M4 4h7v7H4z M13 4h7v7h-7z M4 13h7v7H4z M13 13h7v7h-7z',
  local: 'M3 5h18v11H3z M8 20h8 M12 16v4',
  pod: 'M4 5h4v14H4z M10 5h4v9h-4z M16 5h4v6h-4z',
  server: 'M3 4h18v7H3z M3 13h18v7H3z M7 7.5h.01 M7 16.5h.01',
  external: 'M14 5h5v5 M19 5l-8 8 M11 7H6v11h11v-5',
  workbench: 'M4 5h16v14H4z M7.5 9.5l3 2.5-3 2.5 M12.5 15h4',
  gate: 'M5 5h14v14H5z M9 12l2 2 4-4',
  activity: 'M3 12h4l3-7 4 14 3-7h4',
  done: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M8.5 12.5l2.5 2.5 4.5-5',
  alert: 'M12 4l9 16H3z M12 10v4 M12 17v.5',
  clock: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M12 7.5v5l3 2',
  cross: 'M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z M9 9l6 6 M15 9l-6 6',
  upload: 'M12 16V5 M7 10l5-5 5 5 M5 20h14',
  box: 'M4 8l8-4 8 4v8l-8 4-8-4z M4 8l8 4 8-4 M12 12v8',
  shield: 'M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6z',
};

const PHASE_ICON: Record<CardView['phase'], string> = {
  starting: PATH.activity, working: PATH.activity, waiting: PATH.clock, verifying: PATH.activity,
  ready: PATH.gate, failed: PATH.cross, returning: PATH.upload, returned: PATH.done, merged: PATH.done, broken: PATH.alert,
};


/** 点了、还在 5 秒撤销期里的按钮上写什么。 */
function soon(kind: Act | DrawerAct | null): string {
  if (kind === 'hand_back') return '马上交回…';
  if (kind === 'merge') return '马上合并…';
  if (kind === 'pass' || kind === 'rework') return '马上交审查…';
  return kind === 'propose' ? '马上出卡…' : '马上去做…';
}

function short(text: string, limit = 24): string {
  return text.length > limit ? text.slice(0, limit) + '…' : text;
}

export function renderReviewVisibility(
  $: (id: string) => Pick<HTMLElement, 'hidden'>,
  card: CardView,
  view: Pick<ReturnType<typeof sheet>, 'review'>,
): boolean {
  const review = card.review;
  const showManual = Boolean(card.kind === 'review' && review && !review.sent && ['ready', 'waiting'].includes(card.phase));
  $('home-review-box').hidden = !view.review && !showManual;
  $('home-review-text').hidden = !view.review;
  const manual = $('home-review-manual');
  manual.hidden = !showManual;
  return showManual;
}

export function setupHome(api: HomeApi) {
  const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
  const root = $('home');
  let page: HomePage = 'today';
  let tab: Tab = 'doing';
  let cards: CardView[] = [];
  let failedReads = '';
  let cardsUnavailable = false;
  let vessel: VesselView | null = null;
  /** 用完的 Orca 工作树（第 5 步）。 */
  let tidy: TidyView | null = null;
  let setup: SetupItem[] | null = null;
  let cage: Loaded<CageState>;
  let clean: Loaded<CleanSettings>;
  let health: Loaded<HealthView>;
  let telemetryPreset: TelemetryPreset | null = '7d';
  let telemetryRange = telemetryPresetRange('7d');
  let telemetryAppliedRangeKey: string | null = null;
  let telemetryYearEndMs = Date.now();
  let telemetryQueryError = '';
  const telemetryRangeKey = (range: { startMs: number; endMs: number; label: string }) =>
    `${range.startMs}:${range.endMs}:${range.label}`;
  let drawer: string | null = null;
  let drawerSig = '';
  let opener = '';
  let project = '';
  let shown = true;
  let refreshing: Promise<void> | null = null;
  let again = false;
  let settingUp = false;
  let toastTimer = 0;
  let armTimer = 0;
  let armed = false;
  let armedVersions = '';
  const busy = new Set<string>();
  const pending = new Map<string, number>();
  /** 抽屉里写了一半的回答，按问题记着，重画也不丢。 */
  const drafts = new Map<string, string>();
  /** 排在「全部按推荐」里、5 秒后才做的卡。 */
  const queued = new Set<string>();
  const held = (key: string) => pending.has(key) || queued.has(key);
  const now = () => Math.floor(Date.now() / 1000);
  const inbox = () => {
    const accepted = new Set((vessel?.accepted ?? []).map(pair => pair.join('/')));
    const offers = (vessel?.help ?? []).map(item => ({ ...item, accepted: item.accepted || accepted.has(item.project_id + '/' + item.work_id) }));
    const list = gates(cards, offers, now(), vessel?.cleanup ?? [], vessel?.alerts ?? [], vessel?.asks ?? [], tidy);
    return [...new Map(list.map(item => [item.key, item])).values()];
  };
  const stale = (id: string) => Boolean(id && (cardsUnavailable || !vessel?.connected || vessel.sources?.some(item => item.project === id && !item.available)
    || vessel?.revoked_projects?.includes(id)));
  const partial = () => failedReads || sourceNotice(vessel?.sources ?? []) || vessel?.team_note || vessel?.alerts_note
    || (vessel?.configured && !vessel.connected && !vessel.auth_expired ? '舰艇已断开，待办可能不全。' : '')
    || (vessel?.configured && !vessel.auth_expired && !vessel.sources ? '仅显示已读取的卡，完整范围待核对。' : '');
  const artifacts = setupArtifacts($('home-check-box'));
  const inspection = setupInspection($('home-check-box'));
  const transfer = setupTransfer(id => Boolean(api.native && vessel?.connected && !vessel.auth_expired &&
    vessel.scope === id.scope && vessel.local_execution !== false && vessel.projects.includes(id.project) && !stale(id.project)), refresh);
  const discussion = setupDiscussion($('home-check-box'));
  const discussionReadOnly = (id: string) => !api.native || !vessel?.connected || stale(id);
  const children = setupChildren($('home-check-box'),
    (card, work) => act('start', work, card.goal, card.project), card => transfer.open(runArgs(card)));
  const renderQueue = setupQueue($('home-gates-empty'));
  /** 5 秒撤销期里的动作撤了以后说什么。 */
  const undone = new Map<string, string>();
  const free = (gate: Gate) => !held(gate.key) && !busy.has(gate.key) && !stale(gate.project);
  const homeGoal = $<HTMLInputElement>('home-goal');
  homeGoal.removeAttribute('maxlength');
  const form = $<HTMLFormElement>('home-compose');
  const fields = goalFields(form, homeGoal, '', undefined, () =>
    vessel?.scope && vessel.connected && !vessel.auth_expired && chosenProject() && !stale(chosenProject())
      ? { scope: vessel.scope, project: chosenProject() } : null);
  form.after(fields.templatePanel!);
  const goals = new Map<string, GoalDraft>();
  let goalProject = '';
  let generation = 0;
  const projects = setupProjects(api.native, api.openProject, sendGoal, recover,
    card => discussion.open(card, discussionReadOnly(card.project)));
  const panel = setupPanel({
    root,
    vessel: () => vessel,
    discovered: () => api.discoveredRepos(),
    note,
    changed: (connection) => {
      if (connection) changeOwner(null);
      void refresh().then(() => { if (connection && shown && page === 'projects') void projects.load(); });
      void refreshLocal();
    },
    closeCard: () => closeDrawer(false),
  });
  const voyage = setupVoyage(root, {
    devices: openDevices,
    focusRun(run) {
      if (drawer && drawer !== run) closeDrawer(false);
    },
    show() {
      closeDrawer(false);
      panel.close(false);
      go('today');
      voyage.enter();
    },
    classic(target) {
      closeDrawer(false);
      go(target === 'local' ? 'local' : target === 'projects' || target === 'connect' ? 'projects' : 'today');
      if (target === 'connect') panel.vessel($('home-project-connect'));
      else if (target === 'create') homeGoal.focus();
      else if (target === 'pending') focusGate();
      else root.querySelector<HTMLElement>('[aria-current="page"][data-page]')?.focus();
    },
    open(row, section, from) {
      const scope = vessel?.scope;
      if (!vessel || !scope || vessel.auth_expired || vessel.revoked_projects?.includes(row.project)) return;
      if (section === 'gate') {
        closeDrawer(false);
        go('today');
        focusGate(row.key);
      } else if (section === 'thread' || section === 'web') {
        if (discussionReadOnly(row.project)) return;
        const id = { scope, project: row.project, work_id: row.workId };
        if (section === 'thread') discussion.open(id);
        else if (vessel.projects.includes(row.project)) void call('web', 'vessel_open_web', { ...id, page:'card' });
      } else {
        const card = cards.find(item => runKey(item) === row.run);
        if (!card || !vessel.connected || stale(card.project)) return;
        openDrawer(card, from);
        if (section === 'diff') inspection.expand();
        else if (section !== 'task') {
          const targets = section === 'evidence' ? ['home-check-box', 'home-review-box']
            : ['home-steps-box', 'home-notes-box', 'home-said-box'];
          const part = targets.map(id => $(id)).find(el => !el.hidden);
          if (part) {
            part.tabIndex = -1;
            part.focus({preventScroll:true});
            part.scrollIntoView({block:'start'});
          }
        }
      }
    },
  });

  function focusGate(key?: string) {
    const item = key && root.querySelector<HTMLElement>(`[data-key="${CSS.escape(key + ':main')}"]`);
    const article = item && item.closest<HTMLElement>('.home-gate') || $('home-gates-title');
    article.tabIndex = -1;
    article.focus();
    article.scrollIntoView({ block:'center' });
  }
  const telemetrySync = createOverviewSyncCoordinator<TelemetryOverviewResponse, TelemetryOverviewResponse>({
    fetchRange: (query) => readTelemetryOverview(() => invoke(
      'telemetry_overview',
      buildTelemetryOverviewArgs(query.startMs, query.endMs, -new Date(query.endMs).getTimezoneOffset(), 365) as unknown as Record<string, unknown>,
    ), 'range'),
    fetchYear: (query) => {
      const endMs = query.endMs ?? Date.now();
      return readTelemetryOverview(() => invoke(
        'telemetry_overview',
        buildTelemetryYearArgs(endMs, -new Date(endMs).getTimezoneOffset(), 365) as unknown as Record<string, unknown>,
      ), 'year');
    },
  });
  telemetrySync.subscribe(() => {
    if (page === 'local') renderTelemetry();
  });

  // ---------- 数据 ----------

  function changeOwner(next: VesselView | null) {
    const changed = !next || vessel?.configured !== next.configured || vessel?.auth_expired !== next.auth_expired
      || vessel?.scope !== next.scope || vessel?.endpoint !== next.endpoint || vessel?.member !== next.member;
    if (changed || JSON.stringify(vessel?.revoked_projects) !== JSON.stringify(next?.revoked_projects)) {
      generation++;
      voyage.clear();
      transfer.clear();
      inspection.clear();
      artifacts.clear();
      children.clear();
      discussion.clear();
      closeDrawer(false);
      $('home-asks').replaceChildren();
      $<HTMLInputElement>('home-review-note').value = '';
      $<HTMLInputElement>('home-review-manual-note').value = '';
      drafts.clear();
      if (changed) goals.clear();
      for (const id of next?.revoked_projects ?? []) goals.delete(id);
      fields.restore();
      fields.pending.replaceChildren();
      fields.pending.hidden = true;
      goalProject = '';
      for (const timer of pending.values()) window.clearTimeout(timer);
      pending.clear();
      queued.clear();
      undone.clear();
      $('home-toast').hidden = true;
      cards = [];
      tidy = null;
    }
    vessel = next;
    if (vessel && (!vessel.configured || vessel.auth_expired || !vessel.scope)) {
      vessel = { ...vessel, help: [], given: [], asks: [], cleanup: [], alerts: [], radar: [], projects: [] };
    } else if (vessel?.revoked_projects?.length) {
      const revoked = new Set(vessel.revoked_projects);
      vessel = { ...vessel, help: vessel.help.filter(item => !revoked.has(item.project_id)),
        given: vessel.given?.filter(item => !revoked.has(item.project)),
        asks: vessel.asks?.filter(item => !revoked.has(item.project)),
        projects: vessel.projects.filter(id => !revoked.has(id)) };
    }
    transfer.sync();
    discussion.sync(discussionReadOnly);
    projects.sync(vessel);
  }

  async function refresh() {
    if (!api.native) return render();
    if (refreshing) {
      again = true;
      return refreshing;
    }
    refreshing = (async () => {
      do {
        again = false;
        const ticket = generation;
        const [nextCards, nextVessel, nextTidy] = await Promise.allSettled([
          invoke<CardView[]>('cards_view'),
          invoke<VesselView>('vessel_snapshot'),
          invoke<TidyView>('card_tidy_view'),
        ]);
        if (ticket !== generation) continue;
        const previousScope = vessel?.scope;
        cardsUnavailable = nextCards.status === 'rejected' || nextVessel.status === 'rejected';
        const missed = [nextCards.status === 'rejected' && '本机任务',nextVessel.status === 'rejected' && '舰艇',
          nextTidy.status === 'rejected' && '清理清单'].filter(Boolean);
        failedReads = missed.length ? missed.join('、') + '读取失败，待办可能不全。' : '';
        if (nextVessel.status === 'fulfilled') changeOwner(nextVessel.value);
        else if (vessel) {
          const known = vessel.sources ?? vessel.projects.map(project => ({ project, checked_at: null }));
          changeOwner({ ...vessel, sources: known.map(item => ({ ...item, available: false, complete: false, reason: '刷新失败' })) });
        }
        if (vessel?.configured && !vessel.auth_expired && vessel.scope) {
          // 换人或撤权后只用新一轮并行读取的结果。
          if (ticket !== generation) { if (previousScope) render(); again = true; continue; }
          if (nextCards.status === 'fulfilled') cards = nextCards.value.filter(card =>
            card.scope === vessel?.scope && card.run_id && !vessel?.revoked_projects?.includes(card.project));
          tidy = nextTidy.status === 'fulfilled' && !cardsUnavailable ? nextTidy.value : null;
        }
      } while (again);
    })();
    try {
      await refreshing;
    } finally {
      refreshing = null;
    }
    render();
  }

  async function refreshSetup() {
    if (!api.native || settingUp) return;
    try {
      setup = await invoke<SetupItem[]>('orca_setup_view');
    } catch (error) {
      setup = [{ key: 'error', ok: false, text: message(error) }];
    }
    render();
  }

  async function refreshTelemetry() {
    if (!api.native) {
      renderTelemetry();
      return;
    }
    const endMs = Date.now();
    telemetryYearEndMs = endMs;
    if (telemetryPreset) telemetryRange = telemetryPresetRange(telemetryPreset, new Date(endMs));
    const requested = telemetryRange;
    const requestedKey = telemetryRangeKey(requested);
    const result = await telemetrySync.loadAll(
      { startMs: requested.startMs, endMs: requested.endMs },
      { endMs: telemetryYearEndMs },
    );
    if (result.rangeApplied) {
      telemetryAppliedRangeKey = requestedKey;
    }
    renderTelemetry();
  }

  function switchTelemetryRange(nextRange: { startMs: number; endMs: number; label: string }) {
    telemetryRange = nextRange;
    telemetryAppliedRangeKey = null;
    telemetryQueryError = '';
    const requestedKey = telemetryRangeKey(nextRange);
    renderTelemetry();
    if (!api.native) return;
    void telemetrySync.loadRange({ startMs: nextRange.startMs, endMs: nextRange.endMs }).then((applied) => {
      if (applied) {
        telemetryAppliedRangeKey = requestedKey;
        renderTelemetry();
      }
    });
  }

  async function refreshLocal() {
    if (!api.native) {
      renderTelemetry();
      return;
    }
    const [snapshot, settings] = await Promise.allSettled([
      invoke<{ cage: CageState | null }>('desktop_snapshot'),
      invoke<CleanSettings>('clean_settings'),
    ]);
    if (snapshot.status === 'fulfilled') cage = snapshot.value.cage;
    clean = settings.status === 'fulfilled' ? settings.value : null;
    if (vessel?.configured) {
      try {
        health = await invoke<HealthView>('vessel_health');
      } catch {
        health = null;
      }
    }
    void refreshTelemetry();
    render();
  }

  // ---------- 动作 ----------

  async function call<T>(key: string, command: string, args: Record<string, unknown>, done = ''): Promise<T | undefined> {
    if (busy.has(key)) return undefined;
    if (command.startsWith('card_') && typeof args.project === 'string' && stale(args.project)) {
      note('项目暂时只读，请重新核对后再试。');
      return undefined;
    }
    busy.add(key);
    render();
    const ticket = generation;
    let result: T | undefined;
    try {
      result = await invoke<T>(command, args);
    } catch (error) {
      done = message(error);
    } finally {
      busy.delete(key);
      await refresh();
    }
    if (ticket !== generation) return;
    if (done) note(done);
    return result;
  }

  /** 点了就算数，5 秒内可撤销；到点才真去做。 */
  function later(key: string, text: string, run: () => Promise<unknown>, cancelled = '') {
    if (pending.has(key)) return;
    if (cancelled) undone.set(key, cancelled);
    const timer = window.setTimeout(() => {
      pending.delete(key);
      syncUndo();
      void run();
    }, UNDO_MS);
    pending.set(key, timer);
    note(text, UNDO_MS);
    render();
  }

  function undo() {
    const last = [...pending.keys()].at(-1);
    if (!last) return;
    window.clearTimeout(pending.get(last));
    pending.delete(last);
    if (last === 'bulk') queued.clear();
    const said = undone.get(last);
    undone.delete(last);
    note(said ?? (last === 'bulk' ? '已撤销，什么都没做' : last.startsWith('ask:') ? '已撤销，没有出卡' : '已撤销，没有交回'));
    render();
  }

  function act(kind: Act | DrawerAct, workId: string, title: string, projectId: string,
    local?: CardView, from: HTMLElement | null = null, seen?: TeamAsk) {
    const id = local ? runKey(local) : projectId + '/' + workId;
    const key = 'card:' + id;
    const target = local ? runArgs(local) : { project: projectId, work_id: workId, scope: vessel?.scope };
    switch (kind) {
      case 'hand_back':
      case 'hand_back_merge': {
        if (!local?.pin) return note('缺少本版验收记录，请重新验收');
        const pin = { ...local.pin };
        const include_merge = kind === 'hand_back_merge';
        return later(key, `5 秒后交回${include_merge ? '并尝试合并' : ''}「${short(title)}」· ${pin.head_sha.slice(0, 10)}`, async () => {
          const result = await call<CardView>(key, 'card_hand_back', { ...target, pin, include_merge });
          if (result) note(result.phase === 'merged' ? '本版已合并' : result.receipt ? '本版已交回，回执已核对'
            : result.awaiting ? `等待 ${result.awaiting} 审查，尚未交回` : result.note || '正在交回，等待舰艇回执');
        });
      }
      case 'nudge': return void call(key, 'card_nudge', { ...target, text: null },
        local?.quota ? '跟它说了额度恢复了，让它接着做' : '已把没过的输出发给它，让它接着改');
      case 'open_orca': return void call(key, 'card_open_orca', target);
      case 'retry': return void call(key, 'card_retry', target, '在重试');
      case 'verify': return void call(key, 'card_verify', target, '在重新验收');
      case 'web': return void call(key, 'vessel_open_web', { project: projectId });
      case 'accept': return void call('offer:' + projectId + '/' + workId, 'card_accept', target, '已接单，尚未启动');
      case 'start': return void call('offer:' + projectId + '/' + workId, 'card_start', target, '请在执行现场核对启动状态');
      case 'ack': return void call('alert:' + workId, 'vessel_alert_ack', { id: workId }, '记下了，这条不再提醒你');
      case 'workbench': return api.showWorkbench();
      // 第 4 步：审别人交回的卡、交审查、合并。交审查和合并都要出本机，5 秒内可撤销。
      case 'review': return void call(`team:review:${projectId}/${workId}`, 'card_review_start', target,
        '在 Orca 里起你的 Codex 审一遍了，写好报告会出现在「等你拍板」');
      // 第 5 步：清理用完的工作树。删了就回不来，5 秒内可撤销。
      case 'tidy': {
        if (!tidy?.ready.length || held('tidy') || busy.has('tidy')) return;
        const ticket = generation;
        const { ready, kept } = tidy;
        const targets = ready.map(({ scope, project, key, work_id, worktree, head }) =>
          ({ scope, project, key, work_id, worktree, head }));
        if (!vessel?.scope || targets.some(row => row.scope !== vessel?.scope || stale(row.project))) {
          return note('项目授权尚未核实，请刷新清单。');
        }
        const details = ready.map((item, i) =>
          `${i+1}. ${item.project} · ${item.goal}\n${item.work_id}\n${item.worktree}\n${item.head}`);
        for (const item of kept) details.push(`保留 · ${item.worktree}\n${item.kept}`);
        return void api.confirm('移除工作树，确认后 5 秒内可撤销', `仅清理下列 ${targets.length} 棵工作树`,
          details.join('\n\n')).then(ok => {
          if (!ok || ticket !== generation) return;
          later('tidy', `5 秒后清理 ${targets.length} 棵工作树`, async () => {
            if (ticket !== generation || targets.some(row => stale(row.project))) return note('清单已失效，没有清理。');
            const result = await call<Tidied>('tidy', 'card_tidy', { targets });
            if (result) note(tidiedText(result));
          }, '已撤销，没有清理');
        });
      }
      case 'merge': {
        const team = `team:merge:${projectId}/${workId}`;
        if (!seen?.base_sha || !seen.acceptance_sha256 || !seen.head_sha || seen.kind !== 'merge'
          || seen.work_id !== workId || seen.project !== projectId) return note('本版证据不完整，请先核对舰艇任务板');
        const ticket = generation;
        const { head_sha, base_sha, acceptance_sha256 } = seen;
        return void api.confirm('合入主线，确认后 5 秒内可撤销', `${projectId} · ${title}`,
          `${workId}\n待合入 ${head_sha}\n基线 ${base_sha}\n验收 ${acceptance_sha256}\n请先核对项目要求的审查证据。`).then(ok => {
          if (ok && ticket === generation && !stale(projectId)) later(team, `5 秒后合并「${short(title)}」· ${head_sha.slice(0, 10)}`, () =>
            call(team, 'card_merge', { ...target, head_sha, base_sha, acceptance_sha256 }, '本版已合并'), '已撤销，没有合并');
        });
      }
      case 'pass':
      case 'rework': {
        const brief = Boolean(local?.review?.refused);
        const noteBox = $('home-review-note-box');
        const fromDrawer = drawer === id && Boolean(noteBox && !noteBox.hidden);
        const prepared = prepareReviewSubmit(kind, {
          selected: drafts.get('preset:' + id) ?? CUSTOM_REVIEW_PRESET,
          customText: drafts.get('note:' + id) ?? '',
        }, { fromDrawer });
        if (!prepared.ok) {
          note(prepared.reason);
          if (fromDrawer) {
            const targetEl = prepared.focus === 'select' ? $('home-review-preset') : $('home-review-note');
            targetEl?.focus();
          }
          return;
        }
        const remark = prepared.note ?? '';
        const args = { ...target, verdict: prepared.verdict, brief, ...(remark ? { note: remark } : {}) };
        return later(key, `5 秒后交审查：${ACT_LABEL[kind]}${remark ? '（带上你补的一句）' : ''}`, async () => {
          if (await call<CardView>(key, 'card_review_submit', args, `审查交了：${ACT_LABEL[kind]}`)) {
            drafts.delete('note:' + id);
            drafts.delete('preset:' + id);
            if (drawer === id) {
              const noteInput = $<HTMLInputElement>('home-review-note');
              const presetSelect = $<HTMLSelectElement>('home-review-preset');
              if (noteInput) noteInput.value = '';
              if (presetSelect) presetSelect.value = CUSTOM_REVIEW_PRESET;
            }
          }
        }, '已撤销，没有交审查');
      }
      // 清理请求：在右侧抽屉里核对清单，清或不清。
      case 'clean': return panel.sweep(workId, title, from);
      // 它问你、它想出卡：金卡上有自己的按钮，见 answer、propose。
      case 'answer':
      case 'propose': return;
    }
  }

  async function copyHandover(card: CardView) {
    if (!api.native) {
      note('只在桌面端可生成交接包');
      return;
    }
    const key = 'handover:' + runKey(card);
    const ticket = generation;
    if (busy.has(key)) return;
    busy.add(key);
    renderDrawer();
    try {
      const res = await invoke<HotHandoverResponse>('card_hot_handover', runArgs(card));
      if (ticket !== generation) return;
      let copied = false;
      try {
        if (navigator.clipboard && typeof navigator.clipboard.writeText === 'function') {
          await navigator.clipboard.writeText(res.prompt);
          copied = true;
        }
      } catch {
        copied = false;
      }
      if (ticket === generation) note(formatHandoverCopyToast(res, copied));
    } catch (error) {
      if (ticket === generation) note(message(error));
    } finally {
      busy.delete(key);
      renderDrawer();
    }
  }

  /** 回答它问的话。它停着就马上送过去，在忙就等它停手。 */
  async function answer(card: CardView, ask: number, text: string) {
    const key = askKey(card, ask);
    const view = await call<CardView>(key, 'card_answer', { ...runArgs(card), ask, text });
    if (!view) return;
    drafts.delete(key);
    // 在抽屉里写完：光标挪到标题上，抽屉才能重画出「你答：…」。
    if (typing()) $('home-drawer-title').focus();
    render();
    const reply = view.asks?.find((item) => item.id === ask)?.reply;
    note(reply?.sent ? '答复送过去了' : reply?.delivery ? '答复送达未确认，请到原会话核对'
      : view.permission ? '已记下答复，运行许可需另行处理' : '记下了，它停手就送过去');
  }

  /** 它想出的卡：出，5 秒内可撤销；不出，马上记下。 */
  function propose(gate: Gate, approve: boolean) {
    if (!gate.local) return;
    const args = { ...runArgs(gate.local), ask: gate.ask, approve };
    if (!approve) return void call(gate.key, 'card_decide', args, '没出这张卡');
    later(gate.key, `5 秒后出卡「${short(gate.title)}」`, () => call(gate.key, 'card_decide', args, '卡出了'));
  }

  /** 「装进 Codex」：用 Codex 自己的命令在它的设置里加一条 bridge。 */
  async function installTools() {
    const item = await call<SetupItem>('tools', 'card_tools_install', {});
    if (!item) return;
    setup = [...(setup ?? []).filter((entry) => entry.key !== 'tools'), item];
    note(item.ok ? '装好了：Codex 新开的会话里能用舰桥的工具' : item.text);
    render();
  }

  function bulk(list: Gate[]) {
    const picked = list.filter((gate) => gate.bulk && free(gate));
    if (!picked.length) return;
    const versions = JSON.stringify(picked.map(gate => [gate.key, gate.act, gate.local?.pin]));
    if (!armed || versions !== armedVersions) {
      if (armed) note('待办或版本有变化，请重新确认');
      armedVersions = versions;
      armed = true;
      window.clearTimeout(armTimer);
      armTimer = window.setTimeout(() => { armed = false; render(); }, 4000);
      render();
      return;
    }
    armed = false;
    window.clearTimeout(armTimer);
    for (const gate of picked) queued.add(gate.key);
    const ticket = generation;
    later('bulk', `5 秒后按推荐处理 ${picked.length} 件`, async () => {
      let failed = '';
      for (const gate of picked) {
        if (ticket !== generation || !gate.local) return;
        if (stale(gate.project)) { queued.delete(gate.key); failed ||= '项目已只读'; continue; }
        const target = runArgs(gate.local);
        const command = gate.act === 'hand_back' ? 'card_hand_back' : 'card_nudge';
        queued.delete(gate.key);
        busy.add(gate.key);
        render();
        try {
          if (gate.act === 'hand_back' && !gate.local.pin) throw Error('缺少本版验收记录');
          await invoke(command, gate.act === 'hand_back' ? { ...target, pin: gate.local.pin, include_merge: false } : { ...target, text: null });
        } catch (error) {
          failed ||= message(error);
        } finally {
          busy.delete(gate.key);
        }
      }
      if (ticket !== generation) return;
      note(failed ? `按推荐处理了，有的没做成：${failed}` : `已按推荐处理 ${picked.length} 件`);
      await refresh();
    });
  }

  async function create(event: SubmitEvent) {
    event.preventDefault();
    if (fields.composing() || $<HTMLButtonElement>('home-create').disabled) return;
    const { input, error } = fields.read(vessel?.member);
    if (error) return note(error);
    const target = chosenProject();
    const ticket = generation;
    if (await sendGoal(target, input, fields.pending) && ticket === generation) {
      goals.delete(target);
      fields.restore();
      renderCompose();
    }
  }

  function showLaunch(view: CardView) {
    const detail = view.phase === 'broken' ? '交给 Orca 时出错，点原卡重试'
      : view.phase === 'starting' ? '正在交给 Orca'
      : view.phase === 'working' ? 'Codex 在 Orca 里开工了' : '请查看原卡进度';
    note('卡出了 · ' + view.work_id + '，' + detail + (view.note ? '，' + view.note : ''));
  }

  function receiptState(status: string) {
    return status === 'offered' ? '等对方接' : status === 'accepted' ? '已接单，启动情况另查' : '已交回';
  }

  // 只在用户选中的项目找回回执。查到自派卡也必须单独确认才开工。
  function recover(project: string, box: HTMLElement) {
    box.hidden = true;
    box.replaceChildren();
    if (!project || !vessel?.scope || vessel.auth_expired || vessel.revoked_projects?.includes(project)) return;
    const origin = { project, scope: vessel.scope };
    let saved;
    try { saved = pendingRequest(origin); }
    catch (error) { note(message(error)); return; }
    if (!saved) return;
    const request = saved;
    const ticket = generation;
    const label = node('span', 'home-hint');
    const current = () => ticket === generation && box.contains(label) && box.isConnected;
    const retry = knob('核对原卡', 'home-button', lookup);
    const reset = knob('另起任务', 'home-button', () => {
      if (!current() || busy.has('create')) return;
      if (reset.dataset.armed !== 'yes') {
        reset.dataset.armed = 'yes';
        reset.textContent = '确认另起，原任务可能已发出';
        return;
      }
      try {
        finishRequest(origin, request);
        box.replaceChildren();
        box.hidden = true;
      } catch (error) { note(message(error)); }
    });
    box.hidden = false;
    box.append(label, retry, reset);
    let start: HTMLButtonElement | undefined;
    async function lookup() {
      if (!current() || retry.disabled) return;
      retry.disabled = true;
      start?.remove();
      label.textContent = '正在核对原请求…';
      try {
        const found = await lookupRequest(origin, request);
        if (!current()) return;
        if (!found) {
          label.textContent = '尚未查到原卡。按原收件人、目标和验收方式提交，将沿用原请求号。';
          return;
        }
        const self = found.to_member === vessel?.member;
        const local = cards.some(card => card.project === project && card.work_id === found.work_id && card.kind !== 'review');
        label.textContent = '已找回 ' + found.work_id + ' · ' + found.to_member + ' · '
          + (local ? '已在本机登记，请查看原卡' : receiptState(found.status));
        if (local || found.status === 'returned' || (!self && vessel?.member)) {
          finishRequest(origin, request);
          retry.hidden = reset.hidden = true;
        } else if (self && vessel?.projects.includes(project)) {
          start = knob('继续原卡', 'home-button', async () => {
            if (!current() || !start || start.disabled || busy.has('create')) return;
            start.disabled = true;
            const result = await call<CardView>('create', 'card_start', { ...origin, work_id: found.work_id });
            if (!current()) return;
            if (!result) { start.disabled = false; return; }
            finishRequest(origin, request);
            box.hidden = true;
            box.replaceChildren();
            showLaunch(result);
          });
          box.append(start);
        }
      } catch (error) {
        if (current()) label.textContent = '原卡待核对，已保留请求号。' + message(error);
      } finally {
        retry.disabled = false;
      }
    }
    void lookup();
  }

  async function sendGoal(project: string, input: GoalInput, box: HTMLElement, recheck = fields.recheckTemplate) {
    if (!project || !vessel?.scope || vessel.auth_expired || stale(project) || busy.has('create')) return null;
    const ticket = generation;
    const current = () => ticket === generation && !stale(project);
    busy.add('create');
    render();
    try {
      const origin = { scope:vessel.scope, project };
      if (!await recheck(origin,input,current)) return null;
      const created = await sendRequest(origin, input, current);
      if (!created || !current()) return null;
      if ('card' in created) showLaunch(created.card);
      else {
        const { receipt, recovered } = created;
        note((recovered ? '已找回原卡' : '卡出给 ' + receipt.to_member + ' 了') + ' · ' + receipt.work_id
          + '，' + receiptState(receipt.status));
      }
      recover(project, box);
      return 'card' in created ? created.card.work_id : created.receipt.work_id;
    } catch (error) {
      if (current()) { note(message(error)); recover(project, box); }
      return null;
    } finally {
      busy.delete('create');
      await refresh();
    }
  }

  async function setUpOrca() {
    if (settingUp) return;
    settingUp = true;
    render();
    try {
      setup = await invoke<SetupItem[]>('orca_set_up');
      note(setupView(setup).summary);
    } catch (error) {
      note(message(error));
    } finally {
      settingUp = false;
      render();
    }
  }

  // ---------- 提示条 ----------

  function note(text: string, ms = NOTE_MS) {
    window.clearTimeout(toastTimer);
    $('home-toast-text').textContent = text;
    $('home-toast').hidden = false;
    syncUndo();
    toastTimer = window.setTimeout(() => {
      if (pending.size) return note($('home-toast-text').textContent ?? '', 1000);
      $('home-toast').hidden = true;
    }, ms);
  }

  function syncUndo() {
    $('home-toast-undo').hidden = pending.size === 0;
  }

  // ---------- 画 ----------

  function chosenProject(): string {
    const projects = vessel?.projects ?? [];
    if (!projects.includes(project)) project = projects[0] ?? '';
    return project;
  }

  function render() {
    renderNav();
    if (page === 'today') renderToday();
    else if (page === 'local') renderLocal();
    renderDrawer();
    panel.sync();
  }

  function renderNav() {
    const list = inbox();
    root.querySelectorAll<HTMLButtonElement>('[data-page]').forEach((item) => {
      if (item.dataset.page === page) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    });
    const count = badge(list);
    $('home-badge').textContent = count;
    $('home-badge').hidden = !count;
    const label = $('home-vessel-label');
    const dot = $('home-vessel-dot');
    if (!vessel?.configured) {
      label.textContent = '舰艇 · 没连上';
      dot.dataset.tone = 'muted';
    } else {
      label.textContent = vessel.connected ? '舰艇 · 已连上' : '舰艇 · 连不上';
      dot.dataset.tone = vessel.connected ? 'green' : 'orange';
    }
    $<HTMLButtonElement>('home-pod').disabled = !vessel?.configured;
    $<HTMLButtonElement>('home-devices').disabled = !vessel?.configured;
    const orca = api.native ? orcaState(setup, stats(cards, list).doing) : { text: '只在桌面端可用', tone: 'muted' };
    $('home-orca-state').textContent = orca.text;
    $('home-orca-state').dataset.tone = orca.tone;
    $('home-cage-state').textContent = cageText();
  }

  function cageText(): string {
    if (!api.native) return '只在桌面端可用';
    if (!cage) return '在查';
    if (!cage.available) return '没装，或版本低于 0.2.3';
    return cage.update ? `装好了，${cage.update} 可更新` : '装好了，每次用都要确认固定出口';
  }

  function keepFocus(box: HTMLElement, draw: () => void) {
    const active = document.activeElement;
    const key = active instanceof HTMLElement && box.contains(active) ? active.dataset.key : undefined;
    draw();
    if (key) box.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus();
  }

  function renderToday() {
    const list = inbox();
    const numbers = stats(cards, list);
    const range = partial();
    const queue = renderQueue(cards, list, vessel?.given ?? [], range, stale);
    voyage.update({
      rows: previews(queue, cards, vessel, stale), partial: range, waiting: list.length,
      alert: list.find(item => item.kind === 'alert' && item.error)?.title ?? '',
      configured: !!vessel?.configured, connected: !!vessel?.connected && !vessel.auth_expired,
      status: vessel?.auth_expired ? '登录已过期' : $('home-vessel-label').textContent ?? '',
    });
    $('home-headline').textContent = !api.native ? '这个页面要在舰桥桌面端里用。' : range || headline(vessel, numbers);
    $('home-headline').dataset.tone = range ? 'orange' : 'muted';
    const statBox = $('home-stats');
    keepFocus(statBox, () => statBox.replaceChildren(
      stat('等你拍板', range ? (numbers.gates ? numbers.gates + '+' : '—') : numbers.gates, PATH.gate, 'ink', () => $('home-gates-title').scrollIntoView({ block: 'start', behavior: 'smooth' }), 'stat:gates'),
      stat('在做', cardsUnavailable ? '—' : numbers.doing, PATH.activity, 'ink', () => pickTab('doing', true), 'stat:doing'),
      stat('交回了', cardsUnavailable ? '—' : numbers.back, PATH.done, 'ink', () => pickTab('back', true), 'stat:back'),
      stat('设备告警', !vessel?.connected || vessel.alerts_note ? '—' : numbers.alerts, PATH.alert, numbers.severe ? 'red' : 'ink', () => {
        const alert = root.querySelector<HTMLButtonElement>('.home-gate[data-kind=alert] button:enabled');
        if (alert) alert.focus();
        else if (vessel?.configured) openDevices();
      }, 'stat:alerts'),
    ));
    renderCompose();
    renderGates(list);
    renderRows();
    renderRadar();
  }

  /** 「今天」页底下的风向（第 5 步）：点开在浏览器里看。 */
  function renderRadar() {
    const items = radarRows(vessel?.radar ?? []);
    $('home-radar-box').hidden = items.length === 0;
    const list = $('home-radar');
    keepFocus(list, () => list.replaceChildren(...items.map((item) => {
      const row = node('li', 'home-row');
      const open = knob('', 'home-row-open', () => void call('web', 'vessel_open_link', { url: item.url }), item.key);
      const text = node('span', 'home-row-text');
      text.append(node('span', 'home-row-title', item.title), node('span', 'home-row-sub', item.sub));
      open.append(icon(PATH.external), text);
      open.setAttribute('aria-label', `${item.title}，在浏览器里看`);
      row.append(open);
      return row;
    })));
  }

  function stat(label: string, value: number | string, path: string, tone: Tone | 'ink', pick: () => void, key: string) {
    const item = knob('', 'home-stat', pick, key);
    const top = node('span', 'home-stat-label');
    top.append(node('span', '', label), icon(path));
    const number = node('span', 'home-stat-value', String(value));
    number.dataset.tone = tone;
    item.append(top, number);
    item.setAttribute('aria-label', `${label} ${value}`);
    return item;
  }

  function renderCompose() {
    const goal = $<HTMLInputElement>('home-goal');
    const select = $<HTMLSelectElement>('home-project');
    const submit = $<HTMLButtonElement>('home-create');
    const hint = $('home-compose-hint');
    const projects = vessel?.projects ?? [];
    let reason = '';
    if (!api.native) reason = '这个页面要在舰桥桌面端里用。';
    else if (!vessel?.configured) reason = vessel?.notice || '先连上舰艇，才能出卡。';
    else if (vessel.auth_expired) reason = '舰艇的设备令牌失效了，重新连接后才能出卡。';
    else if (!vessel.scope) reason = '当前身份还未核实，请重新连接。';
    else if (!projects.length) reason = '本机还没关联接卡项目，请到「舰艇项目」查看。';
    // 额度用完不派新卡：说几点恢复，不替你排队。目标可以先写着；出给别人（@成员）不用你的额度。
    const current = chosenProject();
    if (goalProject !== current) {
      goalProject = current;
      fields.restore(goals.get(current));
      recover(current, fields.pending);
    }
    const { input, error } = fields.read(vessel?.member);
    const invalid = stale(current) ? '该项目暂时只读，草稿可继续填写。'
      : !input.to_member && vessel?.local_execution === false ? '请选择有权接单的收件人，此设备不在本机开工。' : goal.value ? error : '';
    const until = reason || input.to_member ? null : exhausted(cards, CARD_AGENT, now());
    const spent = until === null ? '' : `${agentName(CARD_AGENT)} 额度用完，${clock(until, now())} 恢复；到时候再出卡，舰桥不替你排队。`;
    goal.disabled = fields.recipient.disabled = Boolean(reason) || busy.has('create');
    submit.disabled = Boolean(reason || invalid || spent) || busy.has('create');
    submit.textContent = busy.has('create') ? '在出卡…' : '出卡';
    if (select.dataset.projects !== projects.join('\n')) {
      select.dataset.projects = projects.join('\n');
      select.replaceChildren(...projects.map((id) => {
        const option = node('option', '', id);
        option.value = id;
        return option;
      }));
    }
    select.value = current;
    select.hidden = projects.length < 2;
    select.disabled = Boolean(reason) || busy.has('create');
    hint.hidden = !reason && !invalid && !spent;
    keepFocus(hint, () => {
      hint.replaceChildren();
      if (!reason && !invalid && !spent) return;
      hint.append(node('span', '', reason || invalid || spent));
      if (api.native && (!vessel?.configured || vessel.auth_expired)) {
        const link: HTMLButtonElement = knob(vessel?.auth_expired ? '重新连接' : '连接舰艇', 'home-link', () => panel.vessel(link), 'hint:vessel');
        hint.append(link);
      }
    });
  }

  function renderGates(list: Gate[]) {
    const plan = bulkPlan(list.filter(free));
    $('home-gate-count').textContent = partial() ? (list.length ? list.length + '+' : '待核对') : String(list.length);
    $('home-gates-empty').hidden = list.length > 0;
    $('home-gates-empty').textContent = partial() ? '还有项目未核对，暂不能确认是否有待办。' : '没有等你点头的事。';
    const bulkButton = $<HTMLButtonElement>('home-bulk');
    bulkButton.hidden = plan.count === 0;
    bulkButton.disabled = pending.has('bulk');
    bulkButton.querySelector('span')!.textContent = armed ? `再点一下：${plan.summary}` : `全部按推荐 · ${plan.count} 件`;
    bulkButton.dataset.armed = String(armed);
    bulkButton.onclick = () => bulk(list);
    $('home-bulk-note').textContent = plan.skipped ? `${plan.skipped} 件有风险，没算进去` : '';
    const box = $('home-gate-list');
    keepFocus(box, () => syncRows(box, list, gateCard,
      gate => [busy.has(gate.key), held(gate.key), stale(gate.project), generation]));
  }

  function gateCard(gate: Gate): HTMLElement {
    const card = node('article', 'home-gate');
    card.dataset.error = String(gate.error);
    card.dataset.kind = gate.kind;
    const meta = node('p', 'home-gate-meta');
    const tag = gate.kind === 'alert' ? (gate.error ? '严重' : '提醒')
      : gate.error ? '出错' : gate.kind === 'ask' ? '等你回答' : gate.kind === 'propose' ? '等你点头'
        : gate.kind === 'review' ? '等你审查' : gate.kind === 'merge' ? '等你合并' : gate.kind === 'tidy' ? '清理建议' : '等你拍板';
    meta.append(node('span', 'home-gate-tag', tag), node('span', '', gate.source));
    if (gate.local) meta.append(node('span', '', gate.project));
    const version = gate.team ?? gate.local?.pin;
    if (version?.head_sha && (gate.act === 'merge' || gate.act === 'hand_back')) {
      const stamp = node('span', '', version.head_sha.slice(0, 10));
      stamp.title = [version.base_sha, version.head_sha,
        'output_sha256' in version ? version.output_sha256 : version.acceptance_sha256].filter(Boolean).join('\n');
      meta.append(stamp);
    }
    if (gate.since) meta.append(node('span', '', gate.since));
    if (gate.risk === 'risky') meta.append(node('span', 'home-gate-risk', '有风险'));
    const why = node('p', 'home-gate-why', gate.why);
    const actions = node('div', 'home-gate-acts');
    const waiting = held(gate.key);
    const readOnly = stale(gate.project);
    const working = busy.has(gate.key);
    if (readOnly) meta.append(node('span', '', '旧结果，只读'));
    if (gate.kind === 'ask') {
      // 选项各是一个按钮，点了就是回答；要多写几句，去抽屉里写。
      for (const option of gate.options) {
        const pick = knob(option, 'home-gate-other', () => void answer(gate.local!, gate.ask, option), `${gate.key}:option:${option}`);
        pick.disabled = working || readOnly;
        actions.append(pick);
      }
      const write: HTMLButtonElement = knob('', 'home-gate-main', () => openDrawer(gate.local!, write, gate.key), gate.key + ':main');
      write.disabled = working;
      write.append(node('span', '', working ? '在送…' : gate.label));
      actions.append(write);
    } else {
      const run = gate.kind === 'propose' ? () => propose(gate, true) : () => act(gate.act, gate.workId, gate.title, gate.project, gate.local, main, gate.team);
      const main: HTMLButtonElement = knob('', 'home-gate-main', run, gate.key + ':main');
      const remote = vessel?.local_execution === false && (gate.act === 'start' || gate.act === 'review');
      main.disabled = working || waiting || readOnly || remote;
      main.append(node('span', '', remote ? '请在台上执行机继续' : waiting ? soon(gate.act) : working ? '在做…' : gate.label));
      if (gate.rec) main.append(node('span', 'home-gate-rec', '推荐'));
      actions.append(main);
    }
    if (gate.kind === 'card') {
      const other: HTMLButtonElement = knob(gate.other, 'home-gate-other', () => openDrawer(gate.local!, other), gate.key + ':other');
      actions.append(other);
    }
    if (gate.kind === 'propose') {
      const other = knob(gate.other, 'home-gate-other', () => propose(gate, false), gate.key + ':other');
      other.disabled = working || waiting || readOnly;
      actions.append(other);
    }
    if (gate.kind === 'offer' && gate.act === 'start' && vessel?.local_execution !== false && vessel?.scope) {
      const id = { scope: vessel.scope, project: gate.project, work_id: gate.workId };
      const take = knob('换机接手', 'home-gate-other', () => transfer.open(id), gate.key + ':take');
      take.disabled = readOnly || working;
      actions.append(take);
    }
    if (gate.kind === 'alert') actions.append(knob(gate.other, 'home-gate-other', openDevices, gate.key + ':other'));
    card.setAttribute('aria-label',gate.title);
    card.append(meta, node('h3', '', gate.title), node('p', 'home-gate-line', gate.line), why, actions);
    return card;
  }

  function pickTab(next: Tab, focus = false) {
    tab = next;
    renderRows();
    if (focus) $(`home-tab-${next}`).focus();
  }

  function renderRows() {
    const doing = rows(cards, 'doing', now());
    const back = rows(cards, 'back', now());
    const sent = givenRows(vessel?.given ?? [], liveAsks(cards, vessel?.asks ?? []), now());
    const given = [...new Map(sent.map(item => [item.key, item])).values()];
    for (const [id, count] of [['doing', doing.length], ['back', back.length], ['given', given.length]] as const) {
      const control = $(`home-tab-${id}`);
      control.setAttribute('aria-selected', String(tab === id));
      control.tabIndex = tab === id ? 0 : -1;
      control.querySelector('.home-count')!.textContent = id === 'given' && partial() ? (count ? count + '+' : '—') : String(count);
    }
    $('home-rows').setAttribute('aria-labelledby', `home-tab-${tab}`);
    const empty = $('home-rows-empty');
    const shown = tab === 'given' ? given.length : (tab === 'doing' ? doing : back).length;
    empty.hidden = shown > 0;
    empty.textContent = partial() ? '已读范围内没有更多卡。' : tab === 'doing' ? '没有在做的卡。写一句目标，出一张卡。'
      : tab === 'back' ? '还没有交回的卡。' : vessel?.team_note ?? '还没有出给别人的卡。出卡时写上给谁就在这里。';
    const box = $('home-rows');
    keepFocus(box, () => {
      if (tab === 'given') syncRows(box, given, givenItem, row => {
        const key = `team:${row.act}:${row.project}/${row.workId}`;
        return [busy.has(key), held(key), stale(row.project), generation, vessel?.projects.includes(row.project)];
      });
      else syncRows(box, tab === 'doing' ? doing : back, rowItem, row => {
        const key = 'card:' + runKey(row.local);
        return [busy.has(key), held(key), stale(row.local.project), generation];
      });
    });
  }

  function webCardButton(scope: string, project: string, work_id: string, key: string) {
    const button = knob('网页看卡', 'home-button small', () =>
      void call('web', 'vessel_open_web', { page: 'card', project, work_id, scope }), key + ':web-card');
    button.setAttribute('aria-label', `网页看卡 · ${project} · ${work_id}`);
    button.title = '在浏览器里查看这张卡的共享进度、结果与讨论';
    return button;
  }

  /** 「出给别人」的一行：点开在舰艇里看这张卡的项目；等你审查、等你合并的带按钮。 */
  function givenItem(row: GivenRow): HTMLLIElement {
    const item = node('li', 'home-row');
    const open = knob('', 'home-row-open', () => void call('web', 'vessel_open_web', { project: row.project }), row.key);
    const mark = icon(PATH.upload);
    mark.dataset.tone = row.tone;
    const text = node('span', 'home-row-text');
    text.append(node('span', 'home-row-title', row.title), node('span', 'home-row-sub', row.sub));
    open.append(mark, text);
    open.setAttribute('aria-label', `${row.title}，${row.state}，在舰艇里看`);
    const state = node('span', 'home-row-state', row.state);
    state.dataset.tone = row.tone;
    item.append(open, state);
    const scope = vessel?.scope;
    if (api.native && scope) {
      if (vessel?.projects.includes(row.project)) item.append(webCardButton(scope, row.project, row.workId, row.key));
      const discuss = knob('讨论', 'home-button small', () =>
        discussion.open({ scope, project: row.project, work_id: row.workId }, discussionReadOnly(row.project)), row.key + ':discuss');
      discuss.setAttribute('aria-label', '原卡讨论 · ' + row.title);
      item.append(discuss);
    }
    if (row.act) {
      const key = `team:${row.act}:${row.project}/${row.workId}`;
      const waiting = held(key);
      const button = knob(waiting ? soon(row.act) : row.label, 'home-button small', () => act(row.act!, row.workId, row.title, row.project, undefined, null, row.team), row.key + ':act');
      button.disabled = busy.has(key) || waiting || stale(row.project);
      item.append(button);
    }
    return item;
  }

  function rowItem(row: Row): HTMLLIElement {
    const card = row.local;
    const item = node('li', 'home-row');
    const open: HTMLButtonElement = knob('', 'home-row-open', () => openDrawer(card, open), row.key);
    const mark = icon(PHASE_ICON[card.phase]);
    mark.dataset.tone = row.tone;
    const text = node('span', 'home-row-text');
    const title = node('span', 'home-row-title', row.title);
    if (row.unseen) {
      title.dataset.unseen = 'true';
      open.setAttribute('aria-label', `${row.title}，有新进展`);
    }
    text.append(title, node('span', 'home-row-sub', row.sub));
    open.append(mark, text);
    item.append(open);
    if (row.risky) item.append(node('span', 'home-chip', '有风险'));
    const state = node('span', 'home-row-state', row.state);
    state.dataset.tone = row.tone;
    item.append(state);
    if (row.act) {
      const key = 'card:' + runKey(card);
      const waiting = held(key);
      const button = knob(waiting ? soon(row.act) : row.label, 'home-button small', () => act(row.act!, row.workId, row.title, card.project, card), row.key + ':act');
      button.disabled = busy.has(key) || waiting || stale(row.local.project);
      item.append(button);
    }
    return item;
  }

  function renderLocal() {
    const view = setupView(api.native ? setup : null);
    $('home-setup-summary').textContent = api.native ? (settingUp ? '在配…' : view.summary) : '只在桌面端可用';
    const fix = $<HTMLButtonElement>('home-setup');
    fix.hidden = !api.native;
    fix.disabled = settingUp || !setup;
    fix.textContent = settingUp ? '在配…' : view.fixable ? '一键配好' : '再查一遍';
    fix.onclick = () => { if (view.fixable) void setUpOrca(); else { setup = null; render(); void refreshSetup(); } };
    const setupRows = $('home-setup-rows');
    keepFocus(setupRows, () => setupRows.replaceChildren(...view.rows.map((row) => {
      const item = node('li', 'home-line');
      const dot = node('span', 'home-dot');
      dot.dataset.tone = row.state === 'ok' ? 'green' : 'orange';
      const key = node('span', 'home-line-key');
      key.append(dot, node('span', '', row.label));
      const value = node('span', 'home-line-value');
      value.append(node('span', '', row.text));
      if (row.fix) {
        const install = knob(busy.has('tools') ? '在装…' : '装进 Codex', 'home-link', () => void installTools(), 'setup:' + row.key);
        install.disabled = busy.has('tools');
        value.append(install);
      }
      item.append(key, value);
      return item;
    })));
    $('home-setup-install').hidden = !setup?.some((item) => item.key === 'cli' && !item.ok);
    $('home-tools-hint').hidden = !view.rows.some((row) => row.fix);
    renderTelemetry();

    const groups = $('home-local-groups');
    const list = inbox();
    const orca = api.native ? orcaState(setup, stats(cards, list).doing) : { text: '只在桌面端可用', tone: 'muted' as const };
    const endpoint = vessel?.endpoint ? hostOf(vessel.endpoint) : '';
    const configured = Boolean(api.native && vessel?.configured);
    // 每次刷新都重画：光标在哪个按钮上，画完还在那个按钮上（抽屉收起时光标也回到这里）。
    keepFocus(groups, () => groups.replaceChildren(
      group('干活的地方', [
        line('Orca', api.native ? orca.text : '只在桌面端可用', api.native ? ['打开', () => void call('orca', 'card_open_orca', { work_id: null })] : null),
        line('额度', api.native ? quotaText(cards, now()) : '只在桌面端可用', null),
        line('Orca 工作树', api.native ? tidyText(tidy) : '只在桌面端可用',
          api.native && tidy?.ready.length ? [held('tidy') ? '马上清理…' : '清理', () => act('tidy', '', '', '')] : null),
        line('Claude Cage', cageText(), api.native ? ['在工作台里用', api.showWorkbench] : null),
      ]),
      group('舰艇', [
        line('连接', !vessel?.configured ? '没连上' : [vessel.connected ? '已连上' : '连不上', endpoint].filter(Boolean).join(' · '),
          api.native ? [!vessel?.configured ? '连接舰艇' : vessel.auth_expired ? '重新连接' : '改连接', panel.vessel] : null),
        line('项目', configured ? `本机登记 ${vessel!.projects.length} 个` : '连上后显示',
          configured ? ['查看舰艇项目', () => go('projects')] : null),
        line('设备告警', alertsText(configured), configured ? ['看设备', openDevices] : null),
        line('给别人的卡', teamText(configured), null),
      ]),
      group('这台电脑报给舰艇的', [
        line('卡的进度和证据', '代码与验收交回时送出；卡的进展与说明过本机隐私检查后进讨论，敏感内容留本机', null),
        line('设备健康', healthText(configured),
          configured && health ? [busy.has('health') ? '在改…' : health.enabled ? '关掉' : '打开', () => void setHealth(!health!.enabled)] : null,
          configured ? ['看报了什么', panel.health] : null),
      ]),
      group('你给过的授权', [
        line('清理目录', !api.native ? '只在桌面端可用' : clean === undefined ? '在查' : !clean ? '查不到' : clean.enabled ? `允许清理 ${clean.roots.length} 个目录` : '没给',
          api.native ? ['改', panel.clean] : null),
      ]),
    ));
  }

  function renderTelemetry() {
    const box = $('home-telemetry-box');
    if (!box) return;
    const snap = telemetrySync.snapshot();
    const yearEndMs = telemetryYearEndMs;
    const vm = buildTelemetryViewModel(
      { range: snap.range, year: snap.year },
      {
        native: api.native,
        rangeLoading: snap.rangeLoading,
        rangeError: snap.rangeError,
        yearLoading: snap.yearLoading,
        yearError: snap.yearError,
        endMs: yearEndMs,
        tzOffsetMinutes: -new Date(yearEndMs).getTimezoneOffset(),
        rangeLabel: telemetryRange.label,
        rangeMatchesQuery: telemetryAppliedRangeKey === telemetryRangeKey(telemetryRange),
        days: 365,
      },
    );

    $('home-telemetry-status').textContent = vm.statusText;
    $('home-telemetry-error').textContent = telemetryQueryError;
    for (const preset of ['today', '7d', '30d'] as const) {
      const btn = $(`home-telemetry-${preset}`);
      if (btn) btn.setAttribute('aria-pressed', String(telemetryPreset === preset));
    }
    $('home-telemetry-cache-reuse').textContent = vm.cacheMetrics.cacheReuseLabel;
    $('home-telemetry-cache-read').textContent = `纯读命中 ${vm.cacheMetrics.cacheReadRateLabel}`;
    $('home-telemetry-tokens').textContent = vm.tokensText;
    $('home-telemetry-cost').textContent = vm.costText;
    $('home-telemetry-calls').textContent = vm.callsText;
    const degradedEl = $('home-telemetry-degraded');
    degradedEl.hidden = !vm.degradedText;
    degradedEl.textContent = vm.degradedText;
    if (vm.degradedText) degradedEl.dataset.tone = 'orange';
    else delete degradedEl.dataset.tone;

    const mount = $('home-telemetry-heatmap');
    mount.hidden = !vm.heatmapAvailable;
    if (!vm.heatmapAvailable) {
      mount.replaceChildren();
      return;
    }
    const days = vm.grid.days + ' 天本机调用热力图';
    const total = vm.grid.metric === 'calls' ? vm.grid.totalCalls + ' 次调用' : vm.grid.totalTokens + ' tokens';
    mount.replaceChildren(renderHeatmapElement(vm.grid, {
      title: `${days} (${vm.grid.startDate} ~ ${vm.grid.endDate})`,
      ariaLabel: `${days}，共 ${total}`,
    }));
  }

  function healthText(configured: boolean): string {
    if (!configured) return '连上舰艇后再设';
    if (health === undefined) return '在查';
    if (!health) return '查不到';
    if (!health.enabled) return '关：舰艇看不到这台的磁盘，这台出事也不会提醒';
    return health.error ? `开着，这次没报上：${health.error}` : '开：每分钟报在线状态和主盘占用，不报路径和机器名';
  }

  /** 「舰艇」组里「给别人的卡」那一行：出给别人几张，几件等你审查、合并。 */
  function teamText(configured: boolean): string {
    if (!configured) return '连上后显示';
    if (vessel?.team_note) return vessel.team_note;
    const asks = liveAsks(cards, vessel?.asks ?? []);
    const review = asks.filter((ask) => ask.kind === 'review').length;
    const merge = asks.length - review;
    const waiting = [review ? `${review} 张等你审查` : '', merge ? `${merge} 张等你合并` : ''].filter(Boolean).join('，');
    return `出给别人 ${vessel?.given?.length ?? 0} 张` + (waiting ? `；${waiting}` : '');
  }

  function alertsText(configured: boolean): string {
    if (!configured) return '连上后显示';
    if (vessel?.alerts_note) return vessel.alerts_note;
    const count = vessel?.alerts?.length ?? 0;
    return count ? `${count} 条没处理，在「今天」里` : '没有';
  }

  /** 设备健康上报一键开关，舰桥记住你的选择。 */
  async function setHealth(enabled: boolean) {
    await call('health', 'vessel_health_set', { enabled }, enabled ? '设备健康上报开了' : '设备健康上报关了，舰艇不再收到这台的磁盘');
    try {
      health = await invoke<HealthView>('vessel_health');
    } catch {
      health = null;
    }
    panel.healthChanged(health);
    render();
  }

  function openDevices() {
    void call('web', 'vessel_open_web', { project: null, page: 'devices' });
  }

  function group(title: string, items: HTMLLIElement[]) {
    const section = node('section', 'home-box');
    const id = 'home-group-' + title;
    const heading = node('h2', 'home-box-title', title);
    heading.id = id;
    section.setAttribute('aria-labelledby', id);
    const list = node('ul', 'home-list');
    list.append(...items);
    section.append(heading, list);
    return section;
  }

  /** 本机页的一行：左边是什么，右边是状态和按钮；按钮把自己交给动作，抽屉收起时光标好回来。 */
  function line(key: string, value: string, action: [string, (from: HTMLElement) => void] | null, more: [string, (from: HTMLElement) => void] | null = null) {
    const item = node('li', 'home-line');
    const right = node('span', 'home-line-value');
    right.append(node('span', '', value));
    for (const [entry, suffix] of [[action, ''], [more, ':more']] as const) {
      if (!entry) continue;
      const go: HTMLButtonElement = knob(entry[0], 'home-link', () => entry[1](go), 'local:' + key + suffix);
      right.append(go);
    }
    item.append(node('span', 'home-line-key', key), right);
    return item;
  }

  // ---------- 抽屉 ----------

  function openDrawer(card: CardView, from: HTMLElement | null, ask = '') {
    panel.close(false);
    drawer = runKey(card);
    opener = from?.dataset.key ?? '';
    drawerSig = '';
    renderDrawer();
    if (!drawer) return;
    $('home-drawer').hidden = false;
    // 从「写回答…」进来，光标直接落在那个问题的回答框里。
    const input = ask ? root.querySelector<HTMLInputElement>(`[data-key="${CSS.escape('drawer:' + ask + ':input')}"]`) : null;
    if (input) input.focus();
    else $('home-drawer-title').focus();
    if (card.attention === 'unseen' && !stale(card.project)) void invoke('card_seen', runArgs(card)).then(refresh).catch(() => {});
  }

  function closeDrawer(restore = true) {
    if (!drawer) return;
    inspection.close();
    artifacts.close();
    children.close();
    discussion.close();
    drawer = null;
    drawerSig = '';
    $('home-drawer').hidden = true;
    if (restore && opener) root.querySelector<HTMLElement>(`[data-key="${CSS.escape(opener)}"]`)?.focus();
    opener = '';
  }

  /** 正在抽屉里写回答或选审查预设：先不重画，免得打断输入法或下拉选择。 */
  function typing(): boolean {
    const active = document.activeElement;
    if (!active || !$('home-drawer').contains(active)) return false;
    if (active instanceof HTMLInputElement) {
      return active.classList.contains('home-answer-input') || active.id === 'home-review-note';
    }
    return active instanceof HTMLSelectElement && active.id === 'home-review-preset';
  }

  function renderDrawer() {
    if (!drawer) return;
    const card = cards.find(item => runKey(item) === drawer);
    if (!card) return closeDrawer();
    inspection.show(card, stale(card.project) || !api.native);
    artifacts.show(card, stale(card.project) || !api.native);
    const readOnly = stale(card.project) || Boolean(card.paused);
    children.show(card, !api.native || readOnly);
    if (card.scope) discussion.show({ ...card, scope: card.scope }, discussionReadOnly(card.project));
    else discussion.close();
    if (typing() && !readOnly) return;
    const key = 'card:' + drawer;
    const handoverBusy = busy.has('handover:' + drawer);
    const askBusy = (card.asks ?? []).map((ask) => busy.has(askKey(card, ask.id)) || held(askKey(card, ask.id)));
    const webCard = api.native && vessel?.projects.includes(card.project);
    const sig = JSON.stringify([card, readOnly, webCard, busy.has(key), handoverBusy, held(key), askBusy, Math.floor(now() / 60)]);
    if (sig === drawerSig) return;
    drawerSig = sig;
    const view = sheet(card, now());
    $('home-drawer-title').textContent = view.title;
    const state = $('home-drawer-state');
    state.textContent = card.paused ? '本机停写 · 可核对交接' : view.state + (readOnly ? ' · 旧结果，只读' : '');
    state.dataset.tone = view.tone;
    const waiting = held(key);
    const acts = $('home-drawer-acts');
    const handoverButton = knob(
      handoverBusy ? '正在生成交接包…' : '复制交接包',
      'home-button',
      () => void copyHandover(card),
      'drawer:handover',
    );
    handoverButton.disabled = !api.native || handoverBusy || readOnly;
    const change = knob('换机继续', 'home-button', () => transfer.open(runArgs(card)), 'drawer:transfer');
    change.disabled = !api.native || stale(card.project) || busy.has(key) || waiting;
    keepFocus(acts, () => acts.replaceChildren(
      ...view.acts.map(({ act: kind, label, primary }) => {
        const button = knob(primary && waiting ? soon(kind) : label, primary ? 'home-primary' : 'home-button', () => act(kind, card.work_id, card.goal, card.project, card), 'drawer:' + kind);
        button.disabled = busy.has(key) || readOnly || waiting;
        return button;
      }),
      ...(webCard ? [webCardButton(card.scope, card.project, card.work_id, 'drawer')] : []),
      handoverButton,
      ...(!['returned','merged'].includes(card.phase) && card.kind !== 'review' && vessel?.local_execution !== false ? [change] : []),
    ));
    $('home-sheet-given').replaceChildren(...view.given.map(sheetLine));
    $('home-sheet-used-part').hidden = view.used.length === 0;
    $('home-sheet-used').replaceChildren(...view.used.map(sheetLine));
    $('home-sheet-bounds').replaceChildren(...view.bounds.map(sheetLine));
    $('home-sheet-actual').textContent = view.actual;
    const risk = $('home-sheet-risk');
    risk.hidden = !view.risk;
    risk.textContent = view.risk;
    const files = view.files.map((file) => {
      const item = node('li', 'home-file');
      item.append(node('span', 'home-file-path', file.path), node('span', 'home-file-stat', file.stat));
      if (file.risky) item.append(node('span', 'home-chip', '有风险'));
      return item;
    });
    if (view.more) files.push(node('li', 'home-file more', `还有 ${view.more} 个文件`));
    $('home-sheet-files').replaceChildren(...files);
    $('home-check-count').textContent = view.passed;
    $('home-checks').replaceChildren(...view.checks.map((check) => {
      const item = node('li', 'home-check');
      const dot = node('span', 'home-dot');
      dot.dataset.tone = check.state === 'ok' ? 'green' : check.state === 'bad' ? 'red' : 'line';
      const status = node('span', 'home-check-note', check.note);
      status.dataset.tone = check.state === 'ok' ? 'green' : check.state === 'bad' ? 'red' : 'muted';
      item.append(dot, node('span', 'home-check-label', check.label), status);
      return item;
    }));
    const output = $<HTMLDetailsElement>('home-output');
    output.hidden = !view.output;
    $('home-output-text').textContent = view.output;
    $('home-steps-box').hidden = view.steps.length === 0;
    $('home-steps').replaceChildren(...view.steps.map((step) => {
      const item = node('li', 'home-step', step.label);
      item.dataset.state = step.state;
      return item;
    }));
    $('home-said-box').hidden = !view.said;
    if (view.said) {
      const meta = $('home-said-meta');
      meta.textContent = `${view.said.when} · ${view.said.delivery}`;
      meta.dataset.tone = view.said.tone;
      $('home-said-text').textContent = view.said.text;
    }
    $('home-asks-box').hidden = view.asks.length === 0;
    const asks = $('home-asks');
    keepFocus(asks, () => asks.replaceChildren(...view.asks.map((row) => askItem(card, row))));
    const showManual = renderReviewVisibility($, card, view);
    $('home-review-title').textContent = view.review?.title ?? '审查';
    $('home-review-meta').textContent = view.review?.meta ?? '';
    $('home-review-text').textContent = view.review?.text ?? '';
    // 报告写好了、等你定：可以选结论预设或补一句改哪里。
    $('home-review-note-box').hidden = !(card.kind === 'review' && card.phase === 'ready');
    const presetSelect = $<HTMLSelectElement>('home-review-preset');
    if (presetSelect) presetSelect.value = drafts.get('preset:' + drawer) ?? CUSTOM_REVIEW_PRESET;
    $<HTMLInputElement>('home-review-note').value = drafts.get('note:' + drawer) ?? '';
    $('home-check-box').hidden = card.kind === 'review';
    const review = card.review;
    if (showManual && review) {
      const draft = 'manual-review:' + drawer;
      const input = $<HTMLInputElement>('home-review-manual-note');
      const button = $<HTMLButtonElement>('home-review-manual-pass');
      input.value = drafts.get(draft) ?? '';
      input.oninput = () => { drafts.set(draft, input.value); };
      button.disabled = !api.native || readOnly || busy.has(key) || waiting;
      button.onclick = () => {
        const statement = input.value.trim();
        if (!statement) { note('请填人工核验依据'); input.focus(); return; }
        const args = { ...runArgs(card), head_sha: review.head_sha, statement };
        later(key, `5 秒后交人工核验通过 · ${review.head_sha.slice(0, 12)}`, async () => {
          if (await call<CardView>(key, 'card_review_manual_pass', args, '已交人工核验报告')) drafts.delete(draft);
        }, '已撤销人工核验提交');
      };
    }
    $('home-notes-box').hidden = !view.notes.length && !view.summary;
    $('home-notes').replaceChildren(...view.notes.map((entry) => {
      const item = node('li', 'home-note');
      item.append(node('span', 'home-note-text', entry.text), node('span', 'home-note-when', entry.when));
      return item;
    }));
    const summary = $('home-summary');
    summary.hidden = !view.summary;
    summary.textContent = view.summary ? `它交的说明（${view.summary.when}）：${view.summary.text}` : '';
  }

  /** 抽屉里它问你的一句话、它想出的一张卡。没定的，就在这里答、在这里点头。 */
  function askItem(card: CardView, row: AskRow): HTMLLIElement {
    const item = node('li', 'home-ask');
    const head = node('p', 'home-ask-head');
    const dot = node('span', 'home-dot');
    dot.dataset.tone = row.tone === 'blue' ? 'line' : row.tone;
    const state = node('span', 'home-ask-state', row.state);
    state.dataset.tone = row.tone;
    head.append(dot, node('span', 'home-ask-label', row.label), state, node('span', 'home-ask-when', row.when));
    item.append(head, node('p', 'home-ask-text', row.text));
    if (row.reply) item.append(node('p', 'home-ask-reply', row.reply));
    const working = busy.has(row.key) || stale(card.project);
    if (row.open && row.kind === 'question') {
      const form = node('form', 'home-answer');
      for (const option of row.options) {
        const pick = knob(option, 'home-button small', () => void answer(card, row.id, option), `drawer:${row.key}:option:${option}`);
        pick.disabled = working;
        form.append(pick);
      }
      const input = node('input', 'home-input home-answer-input');
      input.type = 'text';
      input.maxLength = 2000;
      input.placeholder = '写一句回答';
      input.setAttribute('aria-label', '回答：' + short(row.text, 40));
      input.dataset.key = `drawer:${row.key}:input`;
      input.value = drafts.get(row.key) ?? '';
      input.oninput = () => drafts.set(row.key, input.value);
      const send = node('button', 'home-primary', working ? '在送…' : '回答');
      send.type = 'submit';
      send.disabled = working;
      send.dataset.key = `drawer:${row.key}:send`;
      const composing = guardComposition(form);
      form.onsubmit = (event) => {
        event.preventDefault();
        if (composing() || working) return;
        const text = input.value.trim();
        if (text) void answer(card, row.id, text);
      };
      form.append(input, send);
      item.append(form);
    }
    if (row.open && row.kind === 'card') {
      const gate = inbox().find((entry) => entry.key === row.key);
      const acts = node('div', 'home-answer');
      if (gate) {
        const waiting = held(gate.key);
        const yes = knob(waiting ? soon('propose') : gate.label, 'home-primary', () => propose(gate, true), `drawer:${row.key}:yes`);
        const no = knob('不出', 'home-button', () => propose(gate, false), `drawer:${row.key}:no`);
        yes.disabled = no.disabled = working || waiting;
        acts.append(yes, no);
      }
      item.append(acts);
    }
    return item;
  }

  function sheetLine(entry: { text: string; note: string }) {
    const item = node('li', 'home-sheet-line');
    item.append(node('span', 'home-sheet-text', entry.text), node('span', 'home-sheet-note', entry.note));
    return item;
  }

  // ---------- 接线 ----------

  function go(next: HomePage, wanted?: string) {
    if (voyage.active()) voyage.leave();
    if (next !== page) window.scrollTo({ top: 0 });
    page = next;
    $('home-today').hidden = page !== 'today';
    $('home-local').hidden = page !== 'local';
    $('home-projects').hidden = page !== 'projects';
    if (page === 'projects') {
      if (wanted) $('home-project-title').focus();
      void projects.load(wanted);
    }
    if (page === 'local') {
      void refreshLocal();
      void refreshSetup();
    }
    render();
  }

  root.querySelectorAll<HTMLButtonElement>('[data-page]').forEach((item) => {
    item.onclick = () => go(item.dataset.page as HomePage);
  });
  $('home-project-connect').onclick = () => panel.vessel($('home-project-connect'));
  $('home-pod').onclick = () => void call('web', 'vessel_open_web', { project: chosenProject() || null });
  $('home-devices').onclick = openDevices;
  $('home-orca-open').onclick = () => void call('orca', 'card_open_orca', { work_id: null });
  $('home-workbench').onclick = api.showWorkbench;
  form.onsubmit = (event) => void create(event);
  form.oninput = event => {
    if (event.target === homeGoal || event.target === fields.recipient) {
      if (goalProject) goals.set(goalProject, fields.draft());
      if (page === 'today') renderCompose();
    }
  };
  $<HTMLSelectElement>('home-project').onchange = (event) => {
    project = (event.target as HTMLSelectElement).value;
    renderCompose();
  };
  $('home-tab-doing').onclick = () => pickTab('doing');
  $('home-tab-back').onclick = () => pickTab('back');
  $('home-tab-given').onclick = () => pickTab('given');
  $('home-tabs').onkeydown = (event) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const order: Tab[] = ['doing', 'back', 'given'];
    const step = event.key === 'ArrowRight' ? 1 : order.length - 1;
    pickTab(order[(order.indexOf(tab) + step) % order.length], true);
  };
  $('home-drawer-close').onclick = () => closeDrawer();
  // 审查卡抽屉里「结论预设」与「补一句改哪里」：边改边记下，点通过/要改时过方向防呆校验。
  const reviewPresetEl = $<HTMLSelectElement>('home-review-preset');
  if (reviewPresetEl) {
    reviewPresetEl.onchange = (event) => {
      if (drawer) drafts.set('preset:' + drawer, (event.target as HTMLSelectElement).value);
    };
  }
  $<HTMLInputElement>('home-review-note').oninput = (event) => {
    if (drawer) drafts.set('note:' + drawer, (event.target as HTMLInputElement).value);
  };
  for (const preset of ['today', '7d', '30d'] as const) {
    const btn = $(`home-telemetry-${preset}`);
    if (btn) {
      btn.onclick = () => {
        telemetryPreset = preset;
        const queryInput = $<HTMLInputElement>('home-telemetry-query');
        if (queryInput) queryInput.value = '';
        switchTelemetryRange(telemetryPresetRange(preset));
      };
    }
  }
  const telemetryForm = $<HTMLFormElement>('home-telemetry-form');
  if (telemetryForm) {
    telemetryForm.onsubmit = (event) => {
      event.preventDefault();
      const inputEl = $<HTMLInputElement>('home-telemetry-query');
      const parsed = parseOverviewTimeQuery(inputEl?.value ?? '');
      if (!parsed.ok) {
        telemetryQueryError = parsed.error;
        renderTelemetry();
        return;
      }
      telemetryPreset = null;
      switchTelemetryRange({ startMs: parsed.startMs, endMs: parsed.endMs, label: parsed.label });
    };
  }
  $('home-toast-undo').onclick = undo;
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || event.isComposing || !shown || document.querySelector('dialog[open]')) return;
    if (!drawer && !panel.isOpen()) return;
    event.preventDefault();
    if (panel.isOpen()) panel.close();
    else closeDrawer();
  });

  if (api.native) {
    let dirty = 0;
    void listen<number>('desktop-dirty', () => {
      if (!shown || dirty) return;
      dirty = window.setTimeout(() => { dirty = 0; if (shown) void refresh(); }, 25);
    });
    window.setInterval(() => { if (shown && !document.hidden) void refresh(); }, 15000);
    window.setInterval(() => { if (shown && !document.hidden) void refreshSetup(); }, 60000);
    document.addEventListener('visibilitychange', () => { if (shown && !document.hidden) void refresh(); });
    void refresh();
    void refreshSetup();
    void refreshLocal();
  } else {
    render();
  }

  return {
    projects,
    showProjects: (id: string) => go('projects', id),
    /** 首页显示或藏起来（切到旧版工作台时）。 */
    show(visible: boolean) {
      shown = visible;
      if (visible) void refresh();
      // 切到旧版工作台：设置抽屉收起，没定的清理单撤掉。
      else panel.close(false);
      if (!visible && page === 'projects') go('today');
    },
  };
}
