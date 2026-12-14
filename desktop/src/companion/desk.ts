import { node, knob, icon } from '../home-dom.ts';
import { syncRows } from '../home-queue.ts';
import { selectWork, type Filter, type Panel, type Work } from './tasks.ts';

export interface DeskSnapshot {
  rows: Work[];
  status: string;
  partial: string;
  waiting: number;
  alert: string;
  connected: boolean;
  configured: boolean;
}
interface Actions {
  classic(target: 'today' | 'projects' | 'local' | 'create' | 'pending' | 'connect'): void;
  open(row: Work, panel: Panel, from: HTMLElement): void;
  devices(): void;
  show(): void;
  focusRun(run: string | undefined): void;
}

const symbols = {
  home: 'M3 10l9-7 9 7v10h-6v-7H9v7H3z',
  cards: 'M3 6h7l2 3h9v11H3z M4 10h16',
  chat: 'M3 4h18v13H9l-6 4z M7 9h10 M7 13h6',
  diff: 'M3 5h18v14H3z M12 5v14 M6 12h3 M15 12h3 M16.5 10.5v3',
  device: 'M3 4h18v13H3z M12 17v3 M8 20h8',
  pen: 'M14 5l5 5 M4 20l5-1L21 7l-5-5L5 14z',
  verify: 'M12 2l8 4v6q0 6-8 10-8-4-8-10V6z M8 12l3 3 5-6',
  theme: 'M12 4V2M12 22v-2M2 12h2m16 0h2M5 5l1 1m12 12 1 1M5 19l1-1M18 6l1-1M7 12a5 5 0 1 0 10 0 5 5 0 1 0-10 0',
  star: 'M6 4h12v17l-6-4-6 4z',
  left: 'M15 6l-6 6 6 6', right:'M9 6l6 6-6 6', search:'M17 17l5 5 M18 11a7 7 0 1 1-14 0 7 7 0 1 1 14 0',
};
type SymbolName = keyof typeof symbols;
function button(label: string, glyph: SymbolName, run: () => void, compact = false) {
  const item = knob('', compact ? 'vb-icon' : 'vb-tool', run);
  item.append(icon(symbols[glyph], 17));
  if (!compact) item.append(node('span', '', label));
  item.title = label;
  item.setAttribute('aria-label', label);
  return item;
}

const viewKey = 'bridge.voyage.view';
const themeKey = 'bridge.voyage.theme';
function pref(key: string) { try { return localStorage.getItem(key); } catch { return null; } }
function store(key: string, value: string) { try { localStorage.setItem(key, value); } catch { /* 仅本窗口 */ } }

export function setupVoyage(home: HTMLElement, actions: Actions) {
  const root = node('main', 'vb');
  root.id = 'home-voyage';
  root.hidden = true;
  const top = node('nav', 'vb-top');
  top.setAttribute('aria-label', '伴航工作台');
  const logo = node('strong', 'vb-brand', '舰桥');
  const mark = icon('M2 18h20M5 21v-3a7 7 0 0 1 14 0v3M10 14l6-11h3l-6 11z', 28);
  logo.prepend(mark);
  const today = button('首页', 'home', () => { search.value = ''; filter = '全部'; paint(); heading.focus(); });
  today.setAttribute('aria-current','page');
  const conversation = button('讨论','chat', () => {
    const row = current();
    if (row?.canDiscuss) actions.open(row,'thread',conversation);
  });
  conversation.title = '打开当前卡片的共享讨论';
  const inspect = button('核对','diff', () => {
    const row = current();
    if (row?.run && !row.stale) actions.open(row,'diff',inspect);
  });
  inspect.title = '分屏核对当前执行的改动';
  inspect.dataset.key = 'vb:inspect-current';
  conversation.hidden = inspect.hidden = true;
  const classic = button('今天', 'cards', () => { store(viewKey, 'classic'); actions.classic('today'); });
  classic.title = '切回原来的今天页';
  const projects = button('舰艇项目', 'cards', () => actions.classic('projects'));
  const local = button('本机', 'device', () => actions.classic('local'));
  const status = node('span', 'vb-status');
  const theme = button('切换深浅色','theme', () => setTheme(root.dataset.theme !== 'light'), true);
  function setTheme(light: boolean) {
    root.dataset.theme = light ? 'light' : 'night';
    theme.setAttribute('aria-pressed', String(light));
    store(themeKey, root.dataset.theme);
  }
  setTheme(pref(themeKey) === 'light');
  const create = button('新建任务', 'pen', () => actions.classic('create'));
  create.classList.add('vb-primary');
  top.append(logo, today, conversation, inspect, projects, local, status, theme, classic, create);
  const scene = node('aside','vb-scene');
  scene.setAttribute('aria-label','伴航');
  const art = node('div','vb-art');
  const identity = node('div','vb-identity');
  const persona = node('div','vb-person');
  const name = node('h2','','伴航');
  const tools = node('div','vb-tools');
  const pending = knob('查看待办','', () => actions.classic('pending'));
  const devices = button('设备','device', actions.devices);
  const refresh = node('span','vb-summary');
  persona.append(name);
  tools.append(pending,devices);
  identity.append(persona,refresh,tools);
  scene.append(art,identity);
  const panel = node('section','vb-content');
  panel.setAttribute('aria-label','当前任务');
  const info = node('div', 'vb-info');
  const phase = node('strong');
  const stamp = node('span');
  const prior = button('上一项','left',() => step(-1),true);
  const next = button('下一项','right',() => step(1),true);
  const star = button('收藏本项','star',() => {
    if (stars.has(selected)) stars.delete(selected); else stars.add(selected);
    paint();
  },true);
  info.append(phase, stamp, prior, next, star);
  const heading = node('h1');
  heading.tabIndex = -1;
  const detail = node('p','vb-detail');
  const note = node('p','vb-warning');
  note.setAttribute('role','status');
  const alert = knob('', 'vb-alert', () => actions.classic('pending'));
  alert.hidden = true;
  const facts = node('div','vb-facts');
  const operations = node('div','vb-actions');
  const shelf = node('section','vb-shelf');
  const filters = node('div','vb-filters');
  const searchBox = node('label','vb-search');
  const search = node('input');
  search.type = 'search';
  search.autocomplete = 'off';
  search.placeholder = '搜索任务、项目或卡号';
  search.setAttribute('aria-label',search.placeholder);
  searchBox.append(icon(symbols.search,16), search);
  let filter: Filter = '全部';
  let selected = '';
  const stars = new Set<string>();
  const tabs = (['全部','待处理','收藏'] as const).map(value => {
    const tab = knob(value,'', () => { filter = value; paint(); });
    filters.append(tab);
    return tab;
  });
  filters.append(searchBox);
  const list = node('ul','vb-list');
  const empty = node('p','vb-empty');
  shelf.append(filters,list,empty);
  panel.append(alert,note,info,heading,detail,facts,operations,shelf);
  const layout = node('div','vb-layout');
  layout.append(scene, panel);
  root.append(top,layout);
  home.prepend(root);
  const entry = button('伴航工作台','home', () => { store(viewKey, 'voyage'); actions.show(); });
  entry.className = 'home-nav';
  entry.id = 'home-voyage-toggle';
  home.querySelector('[data-page="today"]')!.before(entry);
  const dock = node('div','vb-dock');
  home.querySelector('.home-spacer')!.after(dock);

  let state: DeskSnapshot | null = null;
  let visible: Work[] = [];
  let active = false;
  let last = '';
  let companion: ReturnType<typeof import('./portrait.ts').mountPortrait> | undefined;
  function toggle(on: boolean) {
    active = on;
    root.hidden = !on;
    home.toggleAttribute('data-voyage', on);
    if (on) { paint(); window.scrollTo(0,0); }
    companion?.seat();
  }
  function current() { return visible.find(item => item.key === selected); }
  function step(by: number) {
    if (!visible.length) return;
    const i = visible.findIndex(item => item.key === selected);
    selected = visible[(i + by + visible.length) % visible.length].key;
    paint();
    if (document.activeElement === search) list.querySelector('[aria-current="true"]')?.scrollIntoView({block:'nearest'});
  }
  function rowNode(row: Work) {
    const li = node('li');
    const item = knob('', 'vb-line', () => {
      selected = row.key;
      paint();
      if (heading.getBoundingClientRect().top < top.offsetHeight) heading.scrollIntoView({block:'start'});
    }, 'vb:' + row.key);
    const glyph = icon(symbols.cards,18);
    glyph.classList.add('vb-default-folder');
    const title = node('span','vb-line-title',row.title);
    const ref = node('span','vb-ref',row.project);
    item.append(glyph,title,ref,node('span','vb-tag',row.status));
    item.title = [row.project,row.workId,row.title,row.detail].filter(Boolean).join(' · ');
    item.setAttribute('aria-label', [row.project,row.workId,row.title,row.status].join(' · '));
    if (stars.has(row.key)) item.prepend(icon(symbols.star,14));
    item.setAttribute('aria-current',String(selected === row.key));
    item.dataset.state = row.stale || row.group === '异常' ? 'alert' : row.gate ? 'pending' : row.group === '近期结果' ? 'done' : 'normal';
    li.append(item);
    return li;
  }

  function paint() {
    if (!state || !active) return;
    visible = selectWork(state.rows,search.value,filter,stars);
    const row = current() ?? visible[0];
    selected = row?.key ?? '';
    actions.focusRun(row?.run);
    conversation.hidden = !row?.canDiscuss;
    inspect.hidden = !row?.run || row.stale;
    const focused = document.activeElement instanceof HTMLElement && root.contains(document.activeElement)
      ? document.activeElement.dataset.key : '';
    tabs.forEach(tab => tab.setAttribute('aria-pressed', String(filter === tab.textContent)));
    status.textContent = state.status;
    note.textContent = state.partial;
    note.hidden = !state.partial;
    alert.hidden = !state.alert;
    alert.textContent = state.alert ? '严重告警　' + state.alert + '　›' : '';
    pending.textContent = state.waiting ? '全部待办　' + state.waiting + (state.partial ? '+' : '') : '查看待办';
    pending.title = '包括设备告警、清理和其他待确认事项';
    refresh.textContent = !state.configured ? '连接舰艇后，这里会显示你的任务。' : state.partial
      ? '部分项目还需核对。' : state.connected ? '任务队列中有 ' + state.rows.length + ' 项。' : '舰艇已断开。';
    devices.disabled = !state.configured;
    prior.disabled = next.disabled = visible.length < 2;
    star.hidden = !row;
    star.setAttribute('aria-pressed',String(stars.has(selected)));
    star.title = stars.has(selected) ? '取消收藏' : '收藏本项';
    star.setAttribute('aria-label',star.title);
    const noMatch = !!search.value.trim() || filter !== '全部';
    phase.textContent = row?.status ?? (state.connected ? '工作台' : state.status);
    stamp.textContent = row ? row.project + '　/　' + row.workId : '';
    heading.textContent = row?.title || (noMatch ? '没有匹配的任务' : !state.configured ? '连接你的舰艇'
      : !state.connected ? '等待重新连接' : state.partial ? '任务范围待核对' : state.waiting ? '还有待办等你处理' : '接下来，做点什么？');
    detail.textContent = row ? row.detail || '查看这张卡的进度与讨论。' : noMatch ? '换个关键词，或查看全部任务。'
      : !state.configured ? '从舰艇复制入舰信息，连接后就能看到获准访问的项目。'
      : !state.connected ? '连接恢复后再读取任务。不会自动重发操作。'
      : state.partial ? '可回到今天页核对读取结果。' : '在项目中写下目标，或从今天页查看待办。';
    const snapshot = JSON.stringify([row,state.configured,state.connected,state.waiting,noMatch]);
    if (snapshot !== last) {
      last = snapshot;
      facts.replaceChildren();
      operations.replaceChildren();
      function add(target: Panel, title: string, glyph: SymbolName, meta = '', prime = false) {
        if (!row) return;
        const item = button(title, glyph, () => {
          if (current()?.key === row.key) actions.open(row, target, item);
        });
        item.dataset.key = 'vb:' + target;
        if (prime) item.classList.add('vb-primary');
        if (meta) {
          item.append(node('small','',meta), icon(symbols.right,14));
          item.setAttribute('aria-label', title + ' ' + meta);
        }
        (meta ? facts : operations).append(item);
      }
      if (row) {
        if (row.run) {
          if (!row.stale) add('diff','文件变更','diff',row.changes);
          if (!row.stale) {
            add('progress','执行过程','cards',row.execution || row.group);
            add('evidence','验收与回执','verify',row.proof);
          } else facts.append(node('p','vb-warning','连接恢复后可打开最新执行和验收记录。'));
        }
        if (row.gate) add('gate','查看待办','verify','',true);
        if (row.run && !row.gate && !row.stale) add('task','查看任务','cards','',true);
        if (row.canDiscuss) add('thread','项目讨论','chat','',!row.run && !row.gate);
        if (row.canShare) add('web','网页看卡','device');
        if (!operations.childElementCount) operations.append(knob('回到今天','vb-tool',()=>actions.classic('today')));
      } else {
        if (noMatch) operations.append(knob('全部任务','vb-tool vb-primary', () => today.click()));
        else if (!state.configured) operations.append(knob('连接舰艇','vb-tool vb-primary',() => actions.classic('connect')));
        else if (state.waiting) operations.append(knob('查看待办','vb-tool vb-primary',() => actions.classic('pending')));
        else if (state.connected) operations.append(knob('新建一张卡','vb-tool vb-primary',() => actions.classic('create')));
        operations.append(knob('查看舰艇项目','vb-tool',() => actions.classic('projects')));
      }
      companion?.cue(row?.stale ? 'alert' : row?.group === '近期结果' ? 'accept' : 'look');
    }
    syncRows(list, visible, rowNode, row => [selected === row.key,stars.has(row.key)]);
    empty.hidden = !!visible.length;
    empty.textContent = noMatch ? '试试项目名或完整工作号。' : state.partial || !state.connected ? '等待项目清单' : '新任务会出现在这里。';
    if (focused && !document.activeElement?.closest('.vb')) {
      (root.querySelector<HTMLElement>(`[data-key="${CSS.escape(focused)}"]`) ?? heading).focus({preventScroll:true});
    }
  }
  search.oninput = () => { if (!composing) paint(); };
  let composing = false;
  search.addEventListener('compositionstart', () => { composing = true; });
  search.addEventListener('compositionend', () => { composing = false; paint(); });
  search.onkeydown = e => {
    if (e.isComposing || composing) return;
    if (['ArrowUp','ArrowDown'].includes(e.key)) { e.preventDefault(); step(e.key === 'ArrowDown' ? 1 : -1); }
    if (e.key === 'Enter' && current()) { e.preventDefault(); heading.focus(); }
  };
  const preference = pref(viewKey);
  toggle(preference ? preference === 'voyage' : !!import.meta.env.BRIDGE_COMPANION);
  if (import.meta.env.BRIDGE_COMPANION) {
    void import('./portrait.ts').then(({mountPortrait}) => {
      companion = mountPortrait({root,art,dock,name,persona,tools});
    }).catch(() => { name.textContent = '伴航'; });
  }
  return {
    enter() { toggle(true); heading.focus(); },
    leave() { toggle(false); },
    active: () => active,
    update(data: DeskSnapshot) {
      state = data;
      const keys = new Set(data.rows.map(x=>x.key));
      for (const key of stars) if (!keys.has(key)) stars.delete(key);
      paint();
    },
    clear() {
      state = null; visible = []; stars.clear(); selected = last = search.value = '';
      filter = '全部';
      list.replaceChildren(); facts.replaceChildren(); operations.replaceChildren();
      alert.hidden = true;
      for (const el of [phase,stamp,heading,detail,note,status,refresh,pending,alert]) el.textContent = '';
    },
  };
}
