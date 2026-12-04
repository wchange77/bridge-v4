// 舰桥的首页：侧栏、今天、本机，和点开卡片时从右侧滑出的抽屉。只用安全的 DOM 接口。
import { invoke, listen } from './native.ts';
import {
  bulkPlan, badge, gates, headline, orcaState, rows, setupView, sheet, stats,
  type Act, type CardView, type DrawerAct, type Gate, type Row, type SetupItem, type Tab, type Tone, type VesselView,
} from './home-logic.ts';

export type HomePage = 'today' | 'local';

export interface HomeApi {
  native: boolean;
  /** 切到旧版工作台。 */
  showWorkbench(): void;
  /** 打开旧版工作台里的一个设置窗（点它的按钮）。 */
  openLegacy(id: string): void;
}

interface CageState { available: boolean; update: string | null }
/** undefined：还没查；null：查不到。 */
type Loaded<T> = T | null | undefined;
interface CleanSettings { enabled: boolean; roots: string[] }
interface Health { enabled: boolean; error: string | null }

const UNDO_MS = 5000;
const NOTE_MS = 4500;

const PATH = {
  today: 'M4 4h7v7H4z M13 4h7v7h-7z M4 13h7v7H4z M13 13h7v7h-7z',
  local: 'M3 5h18v11H3z M8 20h8 M12 16v4',
  pod: 'M4 5h4v14H4z M10 5h4v9h-4z M16 5h4v6h-4z',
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
  return kind === 'hand_back' ? '马上交回…' : '马上去做…';
}

/** 照 index.html 里的图标模板复制一个，换上路径。 */
export function icon(path: string, size = 18): SVGSVGElement {
  const template = document.getElementById('home-icon') as HTMLTemplateElement;
  const svg = template.content.firstElementChild!.cloneNode(true) as SVGSVGElement;
  svg.setAttribute('width', String(size));
  svg.setAttribute('height', String(size));
  svg.querySelector('path')!.setAttribute('d', path);
  return svg;
}

function node<K extends keyof HTMLElementTagNameMap>(tag: K, className = '', text = ''): HTMLElementTagNameMap[K] {
  const item = document.createElement(tag);
  if (className) item.className = className;
  if (text) item.textContent = text;
  return item;
}

function knob(label: string, className: string, run: () => void, key = ''): HTMLButtonElement {
  const item = node('button', className, label);
  item.type = 'button';
  if (key) item.dataset.key = key;
  item.onclick = run;
  return item;
}

function message(error: unknown): string {
  if (typeof error === 'string') return error;
  if (error instanceof Error) return error.message;
  return '没做成，稍后再试';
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
  let setup: SetupItem[] | null = null;
  let cage: Loaded<CageState>;
  let clean: Loaded<CleanSettings>;
  let health: Loaded<Health>;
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
  /** 排在「全部按推荐」里、5 秒后才做的卡。 */
  const queued = new Set<string>();
  const held = (key: string) => pending.has(key) || queued.has(key);
  const now = () => Math.floor(Date.now() / 1000);
  const inbox = () => gates(cards, vessel?.help ?? [], now(), vessel?.cleanup ?? []);
  const free = (gate: Gate) => !held(gate.key) && !busy.has(gate.key);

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
        const [nextCards, nextVessel] = await Promise.allSettled([
          invoke<CardView[]>('cards_view'),
          invoke<VesselView>('vessel_snapshot'),
        ]);
        if (nextCards.status === 'fulfilled') cards = nextCards.value;
        if (nextVessel.status === 'fulfilled') vessel = nextVessel.value;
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
        health = await invoke<Health>('vessel_health');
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
  function later(key: string, text: string, run: () => Promise<unknown>) {
    if (pending.has(key)) return;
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
    note(last === 'bulk' ? '已撤销，什么都没做' : '已撤销，没有交回');
    render();
  }

  function handBack(workId: string, title: string) {
    later('card:' + workId, `5 秒后交回「${short(title)}」`, () =>
      call('card:' + workId, 'card_hand_back', { work_id: workId }, '已交回，舰艇在复核'));
  }

  function act(kind: Act | DrawerAct, workId: string, title: string, projectId: string) {
    const key = 'card:' + workId;
    switch (kind) {
      case 'hand_back': return handBack(workId, title);
      case 'nudge': return void call(key, 'card_nudge', { work_id: workId, text: null }, '已把没过的输出发给它，让它接着改');
      case 'open_orca': return void call(key, 'card_open_orca', { work_id: workId });
      case 'retry': return void call(key, 'card_retry', { work_id: workId }, '在重试');
      case 'verify': return void call(key, 'card_verify', { work_id: workId }, '在重新验收');
      case 'web': return void call(key, 'vessel_open_web', { project: projectId });
      case 'accept': return void call('offer:' + projectId + '/' + workId, 'card_start', { project: projectId, work_id: workId }, '已接卡，交给 Orca 了');
      case 'workbench':
      case 'clean': return api.showWorkbench();
    }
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
      stat('出错', numbers.broken, PATH.alert, numbers.broken ? 'red' : 'ink', () => $('home-gates-title').scrollIntoView({ block: 'start', behavior: 'smooth' }), 'stat:broken'),
    ));
    renderCompose();
    renderGates(list);
    renderRows();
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
    goal.disabled = Boolean(reason);
    submit.disabled = Boolean(reason) || busy.has('create');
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
    hint.replaceChildren();
    hint.hidden = !reason;
    if (reason) {
      hint.append(node('span', '', reason));
      if (api.native && (!vessel?.configured || vessel.auth_expired)) {
        hint.append(knob('连接舰艇', 'home-link', () => api.openLegacy('vessel-control')));
      }
    }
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
    const meta = node('p', 'home-gate-meta');
    meta.append(node('span', 'home-gate-tag', gate.error ? '出错' : '等你拍板'), node('span', '', gate.source));
    if (gate.since) meta.append(node('span', '', gate.since));
    if (gate.risk === 'risky') meta.append(node('span', 'home-gate-risk', '有风险'));
    const why = node('p', 'home-gate-why');
    why.append(icon(PATH.spark, 16), node('span', '', `推荐「${gate.label}」：${gate.why}`));
    const actions = node('div', 'home-gate-acts');
    const waiting = held(gate.key);
    const main = knob('', 'home-gate-main', () => act(gate.act, gate.workId, gate.title, gate.project), gate.key + ':main');
    main.disabled = busy.has(gate.key) || waiting;
    main.append(node('span', '', waiting ? soon(gate.act) : busy.has(gate.key) ? '在做…' : gate.label), node('span', 'home-gate-rec', '推荐'));
    actions.append(main);
    if (gate.kind === 'card') {
      const other: HTMLButtonElement = knob(gate.other, 'home-gate-other', () => openDrawer(gate.workId, other), gate.key + ':other');
      actions.append(other);
    }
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
    for (const [id, list] of [['doing', doing], ['back', back]] as const) {
      const control = $(`home-tab-${id}`);
      control.setAttribute('aria-selected', String(tab === id));
      control.tabIndex = tab === id ? 0 : -1;
      control.querySelector('.home-count')!.textContent = String(list.length);
    }
    const list = tab === 'doing' ? doing : back;
    $('home-rows').setAttribute('aria-labelledby', `home-tab-${tab}`);
    const empty = $('home-rows-empty');
    empty.hidden = list.length > 0;
    empty.textContent = tab === 'doing' ? '没有在做的卡。写一句目标，出一张卡。' : '还没有交回的卡。';
    const box = $('home-rows');
    keepFocus(box, () => box.replaceChildren(...list.map(rowItem)));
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
    setupRows.replaceChildren(...view.rows.map((row) => {
      const item = node('li', 'home-line');
      const dot = node('span', 'home-dot');
      dot.dataset.tone = row.state === 'ok' ? 'green' : row.state === 'later' ? 'muted' : 'orange';
      const key = node('span', 'home-line-key');
      key.append(dot, node('span', '', row.label));
      item.append(key, node('span', 'home-line-value', row.state === 'later' ? '下一步做' : row.text));
      return item;
    }));
    $('home-setup-install').hidden = !setup?.some((item) => item.key === 'cli' && !item.ok);

    const groups = $('home-local-groups');
    const list = inbox();
    const orca = api.native ? orcaState(setup, stats(cards, list).doing) : { text: '只在桌面端可用', tone: 'muted' as const };
    const endpoint = vessel?.endpoint ? hostOf(vessel.endpoint) : '';
    const configured = Boolean(api.native && vessel?.configured);
    groups.replaceChildren(
      group('干活的地方', [
        line('Orca', api.native ? orca.text : '只在桌面端可用', api.native ? ['打开', () => void call('orca', 'card_open_orca', { work_id: null })] : null),
        line('Claude Cage', cageText(), api.native ? ['在工作台里用', api.showWorkbench] : null),
      ]),
      group('舰艇', [
        line('连接', !vessel?.configured ? '没连上' : [vessel.connected ? '已连上' : '连不上', endpoint].filter(Boolean).join(' · '),
          api.native ? [vessel?.configured ? '改连接' : '连接舰艇', () => api.openLegacy('vessel-control')] : null),
        line('项目', configured ? `${vessel!.projects.length} 个` : '连上后显示',
          configured ? ['在浏览器里看', () => void call('web', 'vessel_open_web', { project: vessel!.projects[0] ?? null })] : null),
      ]),
      group('这台电脑报给舰艇的', [
        line('卡的进度和证据', '交回时才送出，卡上点一下', null),
        line('设备健康', !configured ? '连上舰艇后再设' : health === undefined ? '在查' : !health ? '查不到' : health.enabled ? '开：在线状态和各盘占用' : '关',
          configured ? ['设置', () => api.openLegacy('health-control')] : null),
      ]),
      group('你给过的授权', [
        line('清理目录', !api.native ? '只在桌面端可用' : clean === undefined ? '在查' : !clean ? '查不到' : clean.enabled ? `允许清理 ${clean.roots.length} 个目录` : '没给',
          api.native ? ['改', () => api.openLegacy('clean-control')] : null),
      ]),
    );
  }

  function hostOf(endpoint: string): string {
    try {
      return new URL(endpoint).host;
    } catch {
      return endpoint;
    }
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

  function line(key: string, value: string, action: [string, () => void] | null) {
    const item = node('li', 'home-line');
    const right = node('span', 'home-line-value');
    right.append(node('span', '', value));
    if (action) right.append(knob(action[0], 'home-link', action[1], 'local:' + key));
    item.append(node('span', 'home-line-key', key), right);
    return item;
  }

  // ---------- 抽屉 ----------

  function openDrawer(workId: string, from: HTMLElement | null) {
    drawer = workId;
    opener = from?.dataset.key ?? '';
    drawerSig = '';
    renderDrawer();
    if (!drawer) return;
    $('home-drawer').hidden = false;
    $('home-drawer-title').focus();
    const card = cards.find((item) => item.work_id === workId);
    if (card?.attention === 'unseen') void invoke('card_seen', { work_id: workId }).then(refresh).catch(() => {});
  }

  function closeDrawer() {
    drawer = null;
    drawerSig = '';
    $('home-drawer').hidden = true;
    if (opener) root.querySelector<HTMLElement>(`[data-key="${CSS.escape(opener)}"]`)?.focus();
    opener = '';
  }

  function renderDrawer() {
    if (!drawer) return;
    const card = cards.find((item) => item.work_id === drawer);
    if (!card) return closeDrawer();
    const key = 'card:' + card.work_id;
    const sig = JSON.stringify([card, busy.has(key), held(key), Math.floor(now() / 60)]);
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
  $('home-orca-open').onclick = () => void call('orca', 'card_open_orca', { work_id: null });
  $('home-workbench').onclick = api.showWorkbench;
  $<HTMLFormElement>('home-compose').onsubmit = (event) => void create(event);
  $<HTMLSelectElement>('home-project').onchange = (event) => { project = (event.target as HTMLSelectElement).value; };
  $('home-tab-doing').onclick = () => pickTab('doing');
  $('home-tab-back').onclick = () => pickTab('back');
  $('home-tabs').onkeydown = (event) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    pickTab(tab === 'doing' ? 'back' : 'doing', true);
  };
  $('home-drawer-close').onclick = closeDrawer;
  $('home-toast-undo').onclick = undo;
  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape' || !drawer || !shown || document.querySelector('dialog[open]')) return;
    event.preventDefault();
    closeDrawer();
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
    },
  };
}
