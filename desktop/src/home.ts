// 舰桥的首页：侧栏、今天、本机，和点开卡片时从右侧滑出的抽屉；设置也在右侧抽屉里改（home-panel.ts）。只用安全的 DOM 接口。
import { invoke, listen } from './native.ts';
import type { DiscoveredRepo } from './desk.ts';
import {
  ACT_LABEL, CARD_AGENT, agentName, bulkPlan, badge, clock, exhausted, gates, giveTo, givenRows, headline, hostOf, liveAsks, orcaState, quotaText,
  radarRows, rows, tidiedText, tidyText,
  setupView,
  sheet, stats,
  type Act, type AskRow, type CardView, type CleanSettings, type DrawerAct, type Gate, type GivenRow, type Row, type SetupItem, type Tab,
  type Tidied, type TidyView, type Tone, type VesselView,
} from './home-logic.ts';
import type { HealthView } from './panel-logic.ts';
import { icon, knob, message, node } from './home-dom.ts';
import { setupPanel } from './home-panel.ts';

export type HomePage = 'today' | 'local';

export interface HomeApi {
  native: boolean;
  /** 切到旧版工作台。 */
  showWorkbench(): void;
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
  spark: 'M12 4l1.8 4.6L18 10l-4.2 1.4L12 16l-1.8-4.6L6 10l4.2-1.4z',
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

export function setupHome(api: HomeApi) {
  const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
  const root = $('home');
  let page: HomePage = 'today';
  let tab: Tab = 'doing';
  let cards: CardView[] = [];
  let vessel: VesselView | null = null;
  /** 用完的 Orca 工作树（第 5 步）。 */
  let tidy: TidyView | null = null;
  let setup: SetupItem[] | null = null;
  let cage: Loaded<CageState>;
  let clean: Loaded<CleanSettings>;
  let health: Loaded<HealthView>;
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
  const busy = new Set<string>();
  const pending = new Map<string, number>();
  /** 抽屉里写了一半的回答，按问题记着，重画也不丢。 */
  const drafts = new Map<string, string>();
  /** 排在「全部按推荐」里、5 秒后才做的卡。 */
  const queued = new Set<string>();
  const held = (key: string) => pending.has(key) || queued.has(key);
  const now = () => Math.floor(Date.now() / 1000);
  const inbox = () => gates(cards, vessel?.help ?? [], now(), vessel?.cleanup ?? [], vessel?.alerts ?? [], vessel?.asks ?? [], tidy);
  /** 5 秒撤销期里的动作撤了以后说什么。 */
  const undone = new Map<string, string>();
  const free = (gate: Gate) => !held(gate.key) && !busy.has(gate.key);
  const panel = setupPanel({
    root,
    vessel: () => vessel,
    discovered: () => api.discoveredRepos(),
    note,
    changed: () => { void refresh(); void refreshLocal(); },
    closeCard: () => closeDrawer(false),
  });

  // ---------- 数据 ----------

  async function refresh() {
    if (!api.native) return render();
    if (refreshing) {
      again = true;
      return refreshing;
    }
    refreshing = (async () => {
      do {
        again = false;
        const [nextCards, nextVessel, nextTidy] = await Promise.allSettled([
          invoke<CardView[]>('cards_view'),
          invoke<VesselView>('vessel_snapshot'),
          invoke<TidyView>('card_tidy_view'),
        ]);
        if (nextCards.status === 'fulfilled') cards = nextCards.value;
        if (nextVessel.status === 'fulfilled') vessel = nextVessel.value;
        if (nextTidy.status === 'fulfilled') tidy = nextTidy.value;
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

  async function refreshLocal() {
    if (!api.native) return;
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
    render();
  }

  // ---------- 动作 ----------

  async function call<T>(key: string, command: string, args: Record<string, unknown>, done = ''): Promise<T | undefined> {
    if (busy.has(key)) return undefined;
    busy.add(key);
    render();
    try {
      const result = await invoke<T>(command, args);
      if (done) note(done);
      return result;
    } catch (error) {
      note(message(error));
      return undefined;
    } finally {
      busy.delete(key);
      await refresh();
    }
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

  function handBack(workId: string, title: string) {
    later('card:' + workId, `5 秒后交回「${short(title)}」`, () =>
      call('card:' + workId, 'card_hand_back', { work_id: workId }, '已交回，舰艇在复核'));
  }

  function act(kind: Act | DrawerAct, workId: string, title: string, projectId: string, from: HTMLElement | null = null) {
    const key = 'card:' + workId;
    switch (kind) {
      case 'hand_back': return handBack(workId, title);
      case 'nudge': return void call(key, 'card_nudge', { work_id: workId, text: null },
        cards.find((card) => card.work_id === workId)?.quota ? '跟它说了额度恢复了，让它接着做' : '已把没过的输出发给它，让它接着改');
      case 'open_orca': return void call(key, 'card_open_orca', { work_id: workId });
      case 'retry': return void call(key, 'card_retry', { work_id: workId }, '在重试');
      case 'verify': return void call(key, 'card_verify', { work_id: workId }, '在重新验收');
      case 'web': return void call(key, 'vessel_open_web', { project: projectId });
      case 'accept': return void call('offer:' + projectId + '/' + workId, 'card_start', { project: projectId, work_id: workId }, '已接卡，交给 Orca 了');
      case 'ack': return void call('alert:' + workId, 'vessel_alert_ack', { id: workId }, '记下了，这条不再提醒你');
      case 'workbench': return api.showWorkbench();
      // 第 4 步：审别人交回的卡、交审查、合并。交审查和合并都要出本机，5 秒内可撤销。
      case 'review': return void call(`team:review:${projectId}/${workId}`, 'card_review_start', { project: projectId, work_id: workId },
        '在 Orca 里起你的 Codex 审一遍了，写好报告会出现在「等你拍板」');
      // 第 5 步：清理用完的工作树。删了就回不来，5 秒内可撤销。
      case 'tidy': {
        const count = tidy?.ready.length ?? 0;
        return later('tidy', `5 秒后清理 ${count} 棵工作树`, async () => {
          const result = await call<Tidied>('tidy', 'card_tidy', {});
          if (result) note(tidiedText(result));
        }, '已撤销，没有清理');
      }
      case 'merge': {
        const team = `team:merge:${projectId}/${workId}`;
        return later(team, `5 秒后合并「${short(title)}」`, () => call(team, 'card_merge', { project: projectId, work_id: workId }, '合并了'), '已撤销，没有合并');
      }
      case 'pass':
      case 'rework': {
        const brief = Boolean(cards.find((card) => card.work_id === workId)?.review?.refused);
        // 点「要改」时你在抽屉里补的一句，放在报告最前面。
        const remark = kind === 'rework' ? (drafts.get('note:' + workId) ?? '').trim() : '';
        const args = { work_id: workId, verdict: kind === 'pass' ? 'pass' : 'fail', brief, ...(remark ? { note: remark } : {}) };
        return later(key, `5 秒后交审查：${ACT_LABEL[kind]}${remark ? '（带上你补的一句）' : ''}`, async () => {
          if (await call<CardView>(key, 'card_review_submit', args, `审查交了：${ACT_LABEL[kind]}`)) drafts.delete('note:' + workId);
        }, '已撤销，没有交审查');
      }
      // 清理请求：在右侧抽屉里核对清单，清或不清。
      case 'clean': return panel.sweep(workId, title, from);
      // 它问你、它想出卡：金卡上有自己的按钮，见 answer、propose。
      case 'answer':
      case 'propose': return;
    }
  }

  /** 回答它问的话。它停着就马上送过去，在忙就等它停手。 */
  async function answer(workId: string, ask: number, text: string) {
    const key = `ask:${workId}:${ask}`;
    const view = await call<CardView>(key, 'card_answer', { work_id: workId, ask, text });
    if (!view) return;
    drafts.delete(key);
    // 在抽屉里写完：光标挪到标题上，抽屉才能重画出「你答：…」。
    if (typing()) $('home-drawer-title').focus();
    render();
    const sent = view.asks?.find((item) => item.id === ask)?.reply?.sent;
    note(sent ? '答复送过去了' : '记下了，它停手就送过去');
  }

  /** 它想出的卡：出，5 秒内可撤销；不出，马上记下。 */
  function propose(gate: Gate, approve: boolean) {
    const args = { work_id: gate.workId, ask: gate.ask, approve };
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
    if (!armed) {
      armed = true;
      window.clearTimeout(armTimer);
      armTimer = window.setTimeout(() => { armed = false; render(); }, 4000);
      render();
      return;
    }
    armed = false;
    window.clearTimeout(armTimer);
    for (const gate of picked) queued.add(gate.key);
    later('bulk', `5 秒后按推荐处理 ${picked.length} 件`, async () => {
      let failed = '';
      for (const gate of picked) {
        const command = gate.act === 'hand_back' ? 'card_hand_back' : 'card_nudge';
        queued.delete(gate.key);
        busy.add(gate.key);
        render();
        try {
          await invoke(command, gate.act === 'hand_back' ? { work_id: gate.workId } : { work_id: gate.workId, text: null });
        } catch (error) {
          failed ||= message(error);
        } finally {
          busy.delete(gate.key);
        }
      }
      note(failed ? `按推荐处理了，有的没做成：${failed}` : `已按推荐处理 ${picked.length} 件`);
      await refresh();
    });
  }

  async function create(event: SubmitEvent) {
    event.preventDefault();
    const goalField = $<HTMLInputElement>('home-goal');
    const goal = goalField.value.trim();
    const target = chosenProject();
    if (!goal || !target) return;
    // 开头写 @成员：出给别人，对方在「等你拍板」里接，本机不开工。
    const given = giveTo(goal);
    if (given) {
      const done = await call<null>('create', 'card_give', { project: target, goal: given.goal, to_member: given.member },
        `卡出给 ${given.member} 了，等对方接；交回后请你审查`);
      if (done !== undefined) goalField.value = '';
      return;
    }
    const view = await call<CardView>('create', 'card_create', { project: target, goal, agent: null });
    if (!view) return;
    goalField.value = '';
    if (view.phase === 'broken') note('卡出了，但交给 Orca 时出错：' + (view.note ?? '点开看原因'));
    else if (view.phase === 'starting') note('卡出了，正在交给 Orca' + (view.note ? '：' + view.note : ''));
    else note('卡出了，Codex 在 Orca 里开工了');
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
    else renderLocal();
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
    $('home-headline').textContent = api.native ? headline(vessel, numbers) : '这个页面要在舰桥桌面端里用。';
    const statBox = $('home-stats');
    keepFocus(statBox, () => statBox.replaceChildren(
      stat('等你拍板', numbers.gates, PATH.gate, 'ink', () => $('home-gates-title').scrollIntoView({ block: 'start', behavior: 'smooth' }), 'stat:gates'),
      stat('在做', numbers.doing, PATH.activity, 'ink', () => pickTab('doing', true), 'stat:doing'),
      stat('交回了', numbers.back, PATH.done, 'ink', () => pickTab('back', true), 'stat:back'),
      stat('设备告警', numbers.alerts, PATH.alert, numbers.severe ? 'red' : 'ink', () => $('home-gates-title').scrollIntoView({ block: 'start', behavior: 'smooth' }), 'stat:alerts'),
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

  function stat(label: string, value: number, path: string, tone: Tone | 'ink', pick: () => void, key: string) {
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
    else if (!vessel?.configured) reason = '先连上舰艇，才能出卡。';
    else if (vessel.auth_expired) reason = '舰艇的设备令牌失效了，重新连接后才能出卡。';
    else if (!projects.length) reason = '舰艇还没给你授权项目。';
    // 额度用完不派新卡：说几点恢复，不替你排队。目标可以先写着；出给别人（@成员）不用你的额度。
    const until = reason || giveTo(goal.value) ? null : exhausted(cards, CARD_AGENT, now());
    const spent = until === null ? '' : `${agentName(CARD_AGENT)} 额度用完，${clock(until, now())} 恢复；到时候再出卡，舰桥不替你排队。`;
    goal.disabled = Boolean(reason);
    submit.disabled = Boolean(reason || spent) || busy.has('create');
    submit.textContent = busy.has('create') ? '在出卡…' : '出卡';
    const current = chosenProject();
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
    select.disabled = Boolean(reason);
    hint.hidden = !reason && !spent;
    keepFocus(hint, () => {
      hint.replaceChildren();
      if (!reason && !spent) return;
      hint.append(node('span', '', reason || spent));
      if (api.native && (!vessel?.configured || vessel.auth_expired)) {
        const link: HTMLButtonElement = knob(vessel?.auth_expired ? '重新连接' : '连接舰艇', 'home-link', () => panel.vessel(link), 'hint:vessel');
        hint.append(link);
      }
    });
  }

  function renderGates(list: Gate[]) {
    const plan = bulkPlan(list.filter(free));
    $('home-gate-count').textContent = String(list.length);
    $('home-gates-empty').hidden = list.length > 0;
    const bulkButton = $<HTMLButtonElement>('home-bulk');
    bulkButton.hidden = plan.count === 0;
    bulkButton.disabled = pending.has('bulk');
    bulkButton.querySelector('span')!.textContent = armed ? `再点一下：${plan.summary}` : `全部按推荐 · ${plan.count} 件`;
    bulkButton.dataset.armed = String(armed);
    bulkButton.onclick = () => bulk(list);
    $('home-bulk-note').textContent = plan.skipped ? `${plan.skipped} 件有风险，没算进去` : '';
    const box = $('home-gate-list');
    keepFocus(box, () => box.replaceChildren(...list.map(gateCard)));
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
    if (gate.since) meta.append(node('span', '', gate.since));
    if (gate.risk === 'risky') meta.append(node('span', 'home-gate-risk', '有风险'));
    const why = node('p', 'home-gate-why');
    why.append(icon(PATH.spark, 16), node('span', '', gate.rec ? `推荐「${gate.label}」：${gate.why}` : gate.why));
    const actions = node('div', 'home-gate-acts');
    const waiting = held(gate.key);
    const working = busy.has(gate.key);
    if (gate.kind === 'ask') {
      // 选项各是一个按钮，点了就是回答；要多写几句，去抽屉里写。
      for (const option of gate.options) {
        const pick = knob(option, 'home-gate-other', () => void answer(gate.workId, gate.ask, option), `${gate.key}:option:${option}`);
        pick.disabled = working;
        actions.append(pick);
      }
      const write: HTMLButtonElement = knob('', 'home-gate-main', () => openDrawer(gate.workId, write, gate.key), gate.key + ':main');
      write.disabled = working;
      write.append(node('span', '', working ? '在送…' : gate.label));
      actions.append(write);
    } else {
      const run = gate.kind === 'propose' ? () => propose(gate, true) : () => act(gate.act, gate.workId, gate.title, gate.project, main);
      const main: HTMLButtonElement = knob('', 'home-gate-main', run, gate.key + ':main');
      main.disabled = working || waiting;
      main.append(node('span', '', waiting ? soon(gate.act) : working ? '在做…' : gate.label));
      if (gate.rec) main.append(node('span', 'home-gate-rec', '推荐'));
      actions.append(main);
    }
    if (gate.kind === 'card') {
      const other: HTMLButtonElement = knob(gate.other, 'home-gate-other', () => openDrawer(gate.workId, other), gate.key + ':other');
      actions.append(other);
    }
    if (gate.kind === 'propose') {
      const other = knob(gate.other, 'home-gate-other', () => propose(gate, false), gate.key + ':other');
      other.disabled = working || waiting;
      actions.append(other);
    }
    if (gate.kind === 'alert') actions.append(knob(gate.other, 'home-gate-other', openDevices, gate.key + ':other'));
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
    const given = givenRows(vessel?.given ?? [], liveAsks(cards, vessel?.asks ?? []), now());
    for (const [id, count] of [['doing', doing.length], ['back', back.length], ['given', given.length]] as const) {
      const control = $(`home-tab-${id}`);
      control.setAttribute('aria-selected', String(tab === id));
      control.tabIndex = tab === id ? 0 : -1;
      control.querySelector('.home-count')!.textContent = String(count);
    }
    $('home-rows').setAttribute('aria-labelledby', `home-tab-${tab}`);
    const empty = $('home-rows-empty');
    const shown = tab === 'given' ? given.length : (tab === 'doing' ? doing : back).length;
    empty.hidden = shown > 0;
    empty.textContent = tab === 'doing' ? '没有在做的卡。写一句目标，出一张卡。'
      : tab === 'back' ? '还没有交回的卡。' : vessel?.team_note ?? '还没有出给别人的卡。出卡时写上给谁就在这里。';
    const box = $('home-rows');
    keepFocus(box, () => box.replaceChildren(...(tab === 'given' ? given.map(givenItem) : (tab === 'doing' ? doing : back).map(rowItem))));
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
    if (row.act) {
      const key = `team:${row.act}:${row.project}/${row.workId}`;
      const waiting = held(key);
      const button = knob(waiting ? soon(row.act) : row.label, 'home-button small', () => act(row.act!, row.workId, row.title, row.project), row.key + ':act');
      button.disabled = busy.has(key) || waiting;
      item.append(button);
    }
    return item;
  }

  function rowItem(row: Row): HTMLLIElement {
    const card = cards.find((item) => item.work_id === row.workId)!;
    const item = node('li', 'home-row');
    const open: HTMLButtonElement = knob('', 'home-row-open', () => openDrawer(row.workId, open), row.key);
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
      const key = 'card:' + row.workId;
      const waiting = held(key);
      const button = knob(waiting ? soon(row.act) : row.label, 'home-button small', () => act(row.act!, row.workId, row.title, card.project), row.key + ':act');
      button.disabled = busy.has(key) || waiting;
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
        line('项目', configured ? `${vessel!.projects.length} 个` : '连上后显示',
          configured ? ['在浏览器里看', () => void call('web', 'vessel_open_web', { project: vessel!.projects[0] ?? null })] : null),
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

  function openDrawer(workId: string, from: HTMLElement | null, ask = '') {
    panel.close(false);
    drawer = workId;
    opener = from?.dataset.key ?? '';
    drawerSig = '';
    renderDrawer();
    if (!drawer) return;
    $('home-drawer').hidden = false;
    // 从「写回答…」进来，光标直接落在那个问题的回答框里。
    const input = ask ? root.querySelector<HTMLInputElement>(`[data-key="${CSS.escape('drawer:' + ask + ':input')}"]`) : null;
    if (input) input.focus();
    else $('home-drawer-title').focus();
    const card = cards.find((item) => item.work_id === workId);
    if (card?.attention === 'unseen') void invoke('card_seen', { work_id: workId }).then(refresh).catch(() => {});
  }

  function closeDrawer(restore = true) {
    if (!drawer) return;
    drawer = null;
    drawerSig = '';
    $('home-drawer').hidden = true;
    if (restore && opener) root.querySelector<HTMLElement>(`[data-key="${CSS.escape(opener)}"]`)?.focus();
    opener = '';
  }

  /** 正在抽屉里写回答：先不重画，免得打断输入法。 */
  function typing(): boolean {
    const active = document.activeElement;
    return active instanceof HTMLInputElement && (active.classList.contains('home-answer-input') || active.id === 'home-review-note')
      && $('home-drawer').contains(active);
  }

  function renderDrawer() {
    if (!drawer) return;
    const card = cards.find((item) => item.work_id === drawer);
    if (!card) return closeDrawer();
    if (typing()) return;
    const key = 'card:' + card.work_id;
    const askBusy = (card.asks ?? []).map((ask) => busy.has(`ask:${card.work_id}:${ask.id}`) || held(`ask:${card.work_id}:${ask.id}`));
    const sig = JSON.stringify([card, busy.has(key), held(key), askBusy, Math.floor(now() / 60)]);
    if (sig === drawerSig) return;
    drawerSig = sig;
    const view = sheet(card, now());
    $('home-drawer-title').textContent = view.title;
    const state = $('home-drawer-state');
    state.textContent = view.state;
    state.dataset.tone = view.tone;
    const waiting = held(key);
    const acts = $('home-drawer-acts');
    keepFocus(acts, () => acts.replaceChildren(...view.acts.map(({ act: kind, label, primary }) => {
      const button = knob(primary && waiting ? soon(kind) : label, primary ? 'home-primary' : 'home-button', () => act(kind, card.work_id, card.goal, card.project), 'drawer:' + kind);
      button.disabled = busy.has(key) || (primary && waiting);
      return button;
    })));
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
    $('home-review-box').hidden = !view.review;
    $('home-review-title').textContent = view.review?.title ?? '审查';
    $('home-review-meta').textContent = view.review?.meta ?? '';
    $('home-review-text').textContent = view.review?.text ?? '';
    // 报告写好了、等你定：可以补一句改哪里。
    $('home-review-note-box').hidden = !(card.kind === 'review' && card.phase === 'ready');
    $<HTMLInputElement>('home-review-note').value = drafts.get('note:' + card.work_id) ?? '';
    $('home-check-box').hidden = card.kind === 'review';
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
    const working = busy.has(row.key);
    if (row.open && row.kind === 'question') {
      const form = node('form', 'home-answer');
      for (const option of row.options) {
        const pick = knob(option, 'home-button small', () => void answer(card.work_id, row.id, option), `drawer:${row.key}:option:${option}`);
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
      form.onsubmit = (event) => {
        event.preventDefault();
        const text = input.value.trim();
        if (text) void answer(card.work_id, row.id, text);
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

  function go(next: HomePage) {
    if (next !== page) window.scrollTo({ top: 0 });
    page = next;
    $('home-today').hidden = page !== 'today';
    $('home-local').hidden = page !== 'local';
    if (page === 'local') {
      void refreshLocal();
      void refreshSetup();
    }
    render();
  }

  root.querySelectorAll<HTMLButtonElement>('[data-page]').forEach((item) => {
    item.onclick = () => go(item.dataset.page === 'local' ? 'local' : 'today');
  });
  $('home-pod').onclick = () => void call('web', 'vessel_open_web', { project: chosenProject() || null });
  $('home-devices').onclick = openDevices;
  $('home-orca-open').onclick = () => void call('orca', 'card_open_orca', { work_id: null });
  $('home-workbench').onclick = api.showWorkbench;
  $<HTMLFormElement>('home-compose').onsubmit = (event) => void create(event);
  // 写了 @成员 就不受你的额度限制：边写边看按钮能不能点。
  $<HTMLInputElement>('home-goal').oninput = () => { if (page === 'today') renderCompose(); };
  $<HTMLSelectElement>('home-project').onchange = (event) => { project = (event.target as HTMLSelectElement).value; };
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
  // 审查卡抽屉里「补一句改哪里」：边写边记下，点「要改」时带上。
  $<HTMLInputElement>('home-review-note').oninput = (event) => {
    if (drawer) drafts.set('note:' + drawer, (event.target as HTMLInputElement).value);
  };
  $('home-toast-undo').onclick = undo;
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || event.isComposing || !shown || document.querySelector('dialog[open]')) return;
    if (!drawer && !panel.isOpen()) return;
    event.preventDefault();
    if (panel.isOpen()) panel.close();
    else closeDrawer();
  });

  if (api.native) {
    void listen<number>('desktop-dirty', () => { if (shown) void refresh(); });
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
    /** 首页显示或藏起来（切到旧版工作台时）。 */
    show(visible: boolean) {
      shown = visible;
      if (visible) void refresh();
      // 切到旧版工作台：设置抽屉收起，没定的清理单撤掉。
      else panel.close(false);
    },
  };
}
