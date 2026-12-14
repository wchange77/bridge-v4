// 首页的设置抽屉：连接舰艇、清理目录、设备健康，和舰艇发来的清理请求。都在新界面里办，不跳旧版工作台。只用安全的 DOM 接口。
import { invoke } from './native.ts';
import type { DiscoveredRepo } from './desk.ts';
import {
  cleanLine, cleanPlan, healthLine, healthRows, sweepView, vesselLine,
  type CleanPreview, type CleanSettings, type StateLine, type SweepView, type Tone, type VesselView,
} from './home-logic.ts';
import {
  ADVANCED_FIELDS, connectErrorField, healthReport, isLanHttpOrigin, joinNote, joinRows, parseVesselJoinConfig, vesselConnectRequest, vitals,
  JOIN_CONFIG_LIMIT, LAN_HTTP_NOTICE, VESSEL_PROJECT_LIMIT, type ConnectField, type ConnectRequest, type HealthView, type ProjectDraft,
} from './panel-logic.ts';
import { knob, message, node } from './home-dom.ts';

export type PanelKind = 'vessel' | 'clean' | 'health' | 'sweep';

export interface PanelHost {
  root: HTMLElement;
  vessel(): VesselView | null;
  /** 本机发现的仓库：导入入舰配置后，按它对上各项目的本机目录。 */
  discovered(): readonly DiscoveredRepo[];
  note(text: string): void;
  /** 改完了：重读卡、舰艇和本机页。 */
  changed(connection?: boolean): void;
  /** 收起卡片抽屉：同一时间只开一个抽屉。 */
  closeCard(): void;
}

interface JoinBundle { schema: string; projects: unknown[] }
interface ProjectRow { box: HTMLElement; name: HTMLElement; remove: HTMLButtonElement; id: HTMLInputElement; repo: HTMLInputElement; path: HTMLInputElement }

const ORIGIN_HINT = 'HTTPS 地址，或局域网、Tailscale 里的 HTTP 地址';
const DISARM_MS = 4000;

export function setupPanel(host: PanelHost) {
  const $ = <T extends HTMLElement = HTMLElement>(id: string) => document.getElementById(id) as T;
  const field = (id: string) => $<HTMLInputElement>(id);
  const button = (id: string) => $<HTMLButtonElement>(id);
  const panel = $('home-panel');
  const title = $('home-panel-title');
  const state = $('home-panel-state');
  const views: Record<PanelKind, HTMLElement> = {
    vessel: $('home-vessel-form'), clean: $('home-clean-form'), health: $('home-health'), sweep: $('home-sweep'),
  };
  let kind: PanelKind | null = null;
  let opener = '';
  /** 每开、关一次就加一：慢回来的结果对不上，就不要了。 */
  let generation = 0;
  /** 正在做的事：connect、unlink、save、revoke、sweep；空就是闲着。 */
  let busy = '';

  // ---------- 开、关 ----------

  function open(next: PanelKind, heading: string, from: HTMLElement | null) {
    close(false);
    host.closeCard();
    kind = next;
    generation += 1;
    busy = '';
    opener = from?.dataset.key ?? '';
    for (const [name, view] of Object.entries(views)) view.hidden = name !== next;
    title.textContent = heading;
    setState({ text: '', tone: 'muted' });
    panel.hidden = false;
    panel.scrollTop = 0;
    title.focus();
  }

  /** 收起：没定的清理单撤掉，令牌清掉，光标回到点开它的按钮上。 */
  function close(restore = true) {
    if (!kind) return;
    const was = kind;
    kind = null;
    generation += 1;
    busy = '';
    if (was === 'sweep') dropTicket();
    if (was === 'vessel') forget();
    panel.hidden = true;
    const key = opener;
    opener = '';
    if (restore && key) host.root.querySelector<HTMLElement>(`[data-key="${CSS.escape(key)}"]`)?.focus();
  }

  function setState(line: StateLine) {
    state.textContent = line.text;
    state.dataset.tone = line.tone;
  }

  // ---------- 连接舰艇 ----------

  const vesselForm = $<HTMLFormElement>('home-vessel-form');
  const paste = $<HTMLTextAreaElement>('home-join-json');
  const joinStatus = $('home-join-status');
  const origin = field('home-vessel-origin');
  const originHint = $('home-vessel-origin-hint');
  const token = field('home-vessel-token');
  const projectBox = $('home-vessel-projects');
  const add = button('home-vessel-add');
  const advanced = $<HTMLDetailsElement>('home-vessel-advanced');
  const member = field('home-vessel-member');
  const intel = field('home-vessel-intel');
  const cleanKey = field('home-vessel-key');
  const model = field('home-vessel-model');
  const modelName = field('home-vessel-model-name');
  const vesselError = $('home-vessel-error');
  const vesselActs = $('home-vessel-acts');
  const connectButton = button('home-vessel-connect');
  const unlink = button('home-vessel-unlink');
  const named: Record<Exclude<ConnectField, 'projects'>, HTMLInputElement> = {
    endpoint: origin, token, member, intel, key: cleanKey, model, modelName,
  };
  const rows: ProjectRow[] = [];
  let armed = false;
  let armTimer = 0;
  paste.maxLength = JOIN_CONFIG_LIMIT + 1;

  function input(box: HTMLElement, label: string, value: string, placeholder: string): HTMLInputElement {
    const wrap = node('label', 'home-field');
    const entry = node('input', 'home-input');
    entry.autocomplete = 'off';
    entry.spellcheck = false;
    entry.value = value;
    entry.placeholder = placeholder;
    wrap.append(node('span', 'home-field-label', label), entry);
    box.append(wrap);
    return entry;
  }

  function addProject(value: ProjectDraft = { project_id: '', repo: '', path: '' }): ProjectRow {
    const box = node('div', 'home-project');
    box.setAttribute('role', 'group');
    const name = node('span', 'home-project-name');
    const remove = knob('移除', 'home-link', () => removeProject(row));
    const head = node('div', 'home-project-head');
    head.append(name, remove);
    box.append(head);
    const row: ProjectRow = {
      box, name, remove,
      id: input(box, '项目 ID', value.project_id, '例如 alpha'),
      repo: input(box, '仓库', value.repo, '例如 bridge 或 owner/repo'),
      path: input(box, '本机目录（可选）', value.path, '接代码金卡时才要填'),
    };
    rows.push(row);
    projectBox.append(box);
    numberProjects();
    return row;
  }

  function removeProject(row: ProjectRow) {
    rows.splice(rows.indexOf(row), 1);
    row.box.remove();
    numberProjects();
    add.focus();
  }

  function numberProjects() {
    rows.forEach((row, index) => {
      const label = `项目 ${index + 1}`;
      row.name.textContent = label;
      row.box.setAttribute('aria-label', label);
      row.remove.setAttribute('aria-label', '移除' + label);
    });
    add.disabled = rows.length >= VESSEL_PROJECT_LIMIT;
  }

  function setProjects(list: readonly ProjectDraft[]) {
    for (const row of rows.splice(0)) row.box.remove();
    for (const item of list) addProject(item);
    numberProjects();
  }

  const readProjects = (): ProjectDraft[] => rows.map(({ id, repo, path }) => ({ project_id: id.value, repo: repo.value, path: path.value }));

  function status(text: string, tone: Tone | '' = '') {
    joinStatus.textContent = text;
    if (tone) joinStatus.dataset.tone = tone;
    else delete joinStatus.dataset.tone;
  }

  function originHintSync() {
    originHint.textContent = isLanHttpOrigin(origin.value) || isLanHttpOrigin(intel.value) ? LAN_HTTP_NOTICE : ORIGIN_HINT;
  }

  /** 导入入舰配置：回填地址、项目和「高级」里的几项；令牌还得自己填。 */
  function applyJoin(raw: string, typed: boolean): boolean {
    try {
      const config = parseVesselJoinConfig(raw);
      const filled = joinRows(config.projects, readProjects(), host.discovered());
      origin.value = config.endpoint;
      intel.value = config.intel_endpoint ?? '';
      cleanKey.value = config.clean_signing_key ?? '';
      model.value = config.local_llm_url ?? '';
      modelName.value = config.local_llm_model ?? '';
      if (config.intel_endpoint || config.clean_signing_key || config.local_llm_url || config.local_llm_model) advanced.open = true;
      setProjects(filled);
      paste.value = '';
      clearErrors();
      originHintSync();
      status(joinNote(config), 'green');
      if (typed) token.focus();
      return true;
    } catch (error) {
      if (!typed) return false;
      paste.setAttribute('aria-invalid', 'true');
      status(message(error), 'red');
      paste.focus();
      return false;
    }
  }

  /** 错在哪一栏就把那一栏标红、光标放过去，那句话挪到它下面；认不出来就放在按钮上面。 */
  function connectError(text: string) {
    const name = connectErrorField(text);
    let target: HTMLInputElement | null = null;
    if (name === 'projects') {
      const row = rows.find((item) => !item.id.value.trim() || !item.repo.value.trim()) ?? rows[0];
      target = !row ? null : row.id.value.trim() && !row.repo.value.trim() ? row.repo : row.id;
    } else if (name) {
      target = named[name];
    }
    if (name && ADVANCED_FIELDS.includes(name)) advanced.open = true;
    vesselError.textContent = text;
    if (target) {
      target.closest('.home-field')!.after(vesselError);
      target.setAttribute('aria-invalid', 'true');
      describe(target, true);
      target.focus();
    } else {
      vesselActs.before(vesselError);
    }
  }

  /** 出错的那一栏，读屏时连着那句错一起读；改好了就去掉，原来的提示留着。 */
  function describe(target: Element, on: boolean) {
    const ids = (target.getAttribute('aria-describedby') ?? '').split(/\s+/).filter((id) => id && id !== vesselError.id);
    if (on) ids.push(vesselError.id);
    if (ids.length) target.setAttribute('aria-describedby', ids.join(' '));
    else target.removeAttribute('aria-describedby');
  }

  function clearErrors() {
    vesselError.textContent = '';
    vesselActs.before(vesselError);
    for (const entry of vesselForm.querySelectorAll('[aria-invalid]')) entry.removeAttribute('aria-invalid');
    for (const entry of vesselForm.querySelectorAll(`[aria-describedby~="${vesselError.id}"]`)) describe(entry, false);
  }

  function readRequest(): ConnectRequest | null {
    try {
      return vesselConnectRequest({
        endpoint: origin.value, intel: intel.value, cleanKey: cleanKey.value, model: model.value, modelName: modelName.value,
        token: token.value, memberToken: member.value, projects: readProjects(),
      });
    } catch (error) {
      connectError(message(error));
      return null;
    }
  }

  async function connect() {
    if (busy) return;
    clearErrors();
    disarm();
    const request = readRequest();
    if (!request) return;
    const run = generation;
    busy = 'connect';
    paintVessel();
    try {
      await invoke('vessel_connect', { request });
    } catch (error) {
      if (run !== generation) return host.note('没连上：' + message(error));
      busy = '';
      paintVessel();
      return connectError(message(error));
    }
    if (run === generation) close();
    host.note('连上舰艇了');
    host.changed(true);
  }

  async function disconnect() {
    clearErrors();
    const run = generation;
    busy = 'unlink';
    paintVessel();
    try {
      await invoke('vessel_disconnect');
    } catch (error) {
      if (run !== generation) return host.note('没断开：' + message(error));
      busy = '';
      paintVessel();
      return connectError(message(error));
    }
    model.value = '';
    modelName.value = '';
    if (run === generation) close();
    host.note('断开了，这台电脑不再和舰艇同步');
    host.changed(true);
  }

  function disarm() {
    armed = false;
    window.clearTimeout(armTimer);
    paintVessel();
  }

  function paintVessel() {
    connectButton.disabled = unlink.disabled = Boolean(busy);
    connectButton.textContent = busy === 'connect' ? '在连接…' : '连接';
    unlink.hidden = !host.vessel()?.configured;
    unlink.dataset.armed = String(armed);
    unlink.textContent = busy === 'unlink' ? '在断开…' : armed ? '再点一下：断开' : '断开';
  }

  /** 收起时清掉令牌和粘贴的配置；地址、项目这些不是秘密，留着下次接着改。 */
  function forget() {
    token.value = '';
    member.value = '';
    paste.value = '';
    status('');
    clearErrors();
    armed = false;
    window.clearTimeout(armTimer);
  }

  /** 本机放着入舰配置（舰艇装在这台电脑上）：自动回填。 */
  async function discover(run: number) {
    try {
      const bundle = await invoke<JoinBundle | null>('vessel_local_join_bundle');
      if (run !== generation || !bundle || bundle.schema !== 'bridge-vessel-join-v1' || origin.value.trim()) return;
      if (applyJoin(JSON.stringify(bundle), false)) status(`已自动发现本机舰艇配置（${bundle.projects.length} 个项目），填入设备令牌即可连接。`, 'green');
    } catch {
      // 本机没有入舰配置：照常手填。
    }
  }

  function openVessel(from: HTMLElement | null) {
    const vessel = host.vessel();
    open('vessel', '连接舰艇', from);
    setState(vesselLine(vessel));
    if (!rows.length) addProject();
    if (!origin.value.trim()) {
      if (vessel?.endpoint) origin.value = vessel.endpoint;
      else void discover(generation);
    }
    advanced.open = Boolean(intel.value.trim() || cleanKey.value.trim() || model.value.trim() || modelName.value.trim());
    originHintSync();
    paintVessel();
  }

  vesselForm.onsubmit = (event) => {
    event.preventDefault();
    void connect();
  };
  vesselForm.addEventListener('input', (event) => {
    const target = event.target as HTMLElement;
    if (target.getAttribute('aria-invalid') === 'true') target.removeAttribute('aria-invalid');
  });
  paste.addEventListener('input', () => status(''));
  origin.addEventListener('input', originHintSync);
  intel.addEventListener('input', originHintSync);
  button('home-join-apply').onclick = () => applyJoin(paste.value, true);
  add.onclick = () => addProject().id.focus();
  unlink.onclick = () => {
    if (busy) return;
    if (armed) {
      armed = false;
      window.clearTimeout(armTimer);
      return void disconnect();
    }
    armed = true;
    armTimer = window.setTimeout(disarm, DISARM_MS);
    paintVessel();
  };
  button('home-vessel-cancel').onclick = () => close();

  // ---------- 清理目录 ----------

  const cleanForm = $<HTMLFormElement>('home-clean-form');
  const allow = field('home-clean-enabled');
  const roots = $<HTMLTextAreaElement>('home-clean-roots');
  const cleanError = $('home-clean-error');
  const save = button('home-clean-save');
  const revoke = button('home-clean-revoke');
  /** 存在本机的那份；没读到就不让存。 */
  let saved: CleanSettings | null = null;

  async function openClean(from: HTMLElement | null) {
    open('clean', '清理目录', from);
    const run = generation;
    saved = null;
    cleanError.textContent = '';
    roots.removeAttribute('aria-invalid');
    setState({ text: '在查…', tone: 'muted' });
    paintClean();
    try {
      const settings = await invoke<CleanSettings>('clean_settings');
      if (run !== generation) return;
      saved = settings;
      allow.checked = settings.enabled;
      roots.value = settings.roots.join('\n');
      setState(cleanLine(settings));
    } catch (error) {
      if (run !== generation) return;
      setState({ text: '查不到清理设置', tone: 'orange' });
      cleanError.textContent = message(error);
    }
    paintClean();
  }

  function paintClean() {
    const ready = Boolean(saved) && !busy;
    allow.disabled = roots.disabled = save.disabled = revoke.disabled = !ready;
    save.textContent = busy === 'save' ? '在保存…' : '保存';
    revoke.hidden = !saved?.enabled;
    revoke.textContent = busy === 'revoke' ? '在撤回…' : '撤回授权';
  }

  async function configure(what: string, settings: CleanSettings, done: string) {
    cleanError.textContent = '';
    roots.removeAttribute('aria-invalid');
    const run = generation;
    busy = what;
    paintClean();
    try {
      await invoke('clean_configure', { settings });
    } catch (error) {
      if (run !== generation) return host.note('没存上：' + message(error));
      busy = '';
      paintClean();
      cleanError.textContent = message(error);
      return;
    }
    if (run === generation) close();
    host.note(done);
    host.changed();
  }

  cleanForm.onsubmit = (event) => {
    event.preventDefault();
    if (!saved || busy) return;
    const plan = cleanPlan(allow.checked, roots.value);
    if (plan.error) {
      cleanError.textContent = plan.error;
      roots.setAttribute('aria-invalid', 'true');
      roots.focus();
      return;
    }
    void configure('save', { enabled: allow.checked, roots: plan.roots },
      allow.checked ? `已保存：允许清理 ${plan.roots.length} 个目录` : '已保存：不接收清理金卡');
  };
  roots.addEventListener('input', () => roots.removeAttribute('aria-invalid'));
  revoke.onclick = () => {
    if (saved && !busy) void configure('revoke', { enabled: false, roots: saved.roots }, '已撤回清理授权，舰艇不能再请这台电脑清理');
  };
  button('home-clean-cancel').onclick = () => close();

  // ---------- 设备健康 ----------

  async function openHealth(from: HTMLElement | null) {
    open('health', '设备健康上报', from);
    const run = generation;
    setState({ text: '在查…', tone: 'muted' });
    $('home-health-rows').replaceChildren();
    $('home-health-json').textContent = '';
    $('home-health-local').textContent = '';
    try {
      const view = await invoke<HealthView>('vessel_health');
      if (run === generation) showHealth(view);
    } catch (error) {
      if (run === generation) setState({ text: '查不到：' + message(error), tone: 'orange' });
    }
  }

  function showHealth(view: HealthView) {
    setState(healthLine(view));
    $('home-health-sent-title').textContent = view.enabled ? '报给舰艇的' : '打开以后报给舰艇的';
    $('home-health-rows').replaceChildren(...healthRows(view).map(({ label, value }) => {
      const item = node('li', 'home-line');
      item.append(node('span', 'home-line-key', label), node('span', 'home-line-value', value));
      return item;
    }));
    $('home-health-json').textContent = JSON.stringify(healthReport(view), null, 2);
    $('home-health-local').textContent = vitals(view.local);
  }

  // ---------- 舰艇的清理请求 ----------

  const sweepYes = button('home-sweep-yes');
  const sweepNo = button('home-sweep-no');
  const sweepError = $('home-sweep-error');
  /** 本机核对过、还没定的清理单；收起抽屉就撤掉。 */
  let ticket = '';
  let confirmGuard = false;

  async function openSweep(id: string, heading: string, from: HTMLElement | null) {
    open('sweep', heading, from);
    const run = generation;
    ticket = '';
    confirmGuard = false;
    sweepError.textContent = '';
    setState({ text: '在本机核对路径和 BLAKE2b…', tone: 'muted' });
    showSweep(null);
    paintSweep();
    try {
      const preview = await invoke<CleanPreview>('clean_preview', { id });
      if (run !== generation) return void invoke('clean_cancel', { ticket: preview.ticket }).catch(() => {});
      ticket = preview.ticket;
      const view = sweepView(preview);
      confirmGuard = view.confirm;
      title.textContent = view.title;
      setState({ text: view.state, tone: view.tone });
      showSweep(view);
    } catch (error) {
      if (run !== generation) return;
      setState({ text: '没核对成，不能清理', tone: 'red' });
      sweepError.textContent = message(error);
    }
    paintSweep();
  }

  function showSweep(view: SweepView | null) {
    const files = (view?.files ?? []).map((path) => {
      const item = node('li', 'home-file');
      item.append(node('span', 'home-file-path', path));
      return item;
    });
    if (view?.more) files.push(node('li', 'home-file more', `还有 ${view.more} 个文件`));
    $('home-sweep-files').replaceChildren(...files);
    $('home-sweep-sheet').hidden = !view;
    $('home-sweep-notice').hidden = !view?.notice.length;
    $('home-sweep-notice-list').replaceChildren(...(view?.notice ?? []).map((line) => node('li', '', line)));
    $('home-sweep-hashes-box').hidden = !view;
    $<HTMLDetailsElement>('home-sweep-hashes-box').open = false;
    $('home-sweep-hashes').textContent = view?.hashes ?? '';
  }

  function paintSweep() {
    sweepYes.disabled = !ticket || Boolean(busy);
    sweepNo.disabled = Boolean(busy);
    sweepYes.textContent = busy === 'sweep' ? '在清理…' : '清理';
  }

  function dropTicket() {
    if (!ticket) return;
    const old = ticket;
    ticket = '';
    void invoke('clean_cancel', { ticket: old }).catch(() => {});
  }

  async function sweep() {
    if (!ticket || busy) return;
    const run = generation;
    const used = ticket;
    // 交出去了：这时收起抽屉也不撤。
    ticket = '';
    sweepError.textContent = '';
    busy = 'sweep';
    paintSweep();
    try {
      await invoke('clean_execute', confirmGuard ? { ticket: used, confirm_guard: true } : { ticket: used });
    } catch (error) {
      if (run !== generation) return host.note('没清理成：' + message(error));
      ticket = used;
      busy = '';
      paintSweep();
      sweepError.textContent = message(error);
      return;
    }
    if (run === generation) close();
    host.note('搬进待删除区了，回执会随连接送给舰艇');
    host.changed();
  }

  sweepYes.onclick = () => void sweep();
  sweepNo.onclick = () => {
    if (busy) return;
    close();
    host.note('没清理，这条请求还在「等你拍板」里');
  };

  $('home-panel-close').onclick = () => close();

  return {
    /** 连接舰艇、改连接、断开。 */
    vessel: openVessel,
    /** 清理目录：允不允许、哪些目录。 */
    clean: (from: HTMLElement | null) => void openClean(from),
    /** 设备健康：报给舰艇的原样，和只在本机看的几个数。 */
    health: (from: HTMLElement | null) => void openHealth(from),
    /** 舰艇的一张清理请求：在本机核对，清或不清。 */
    sweep: (id: string, heading: string, from: HTMLElement | null) => void openSweep(id, heading, from),
    close,
    isOpen: () => kind !== null,
    /** 首页重画时跟着更新：连接状态、断开按钮。 */
    sync() {
      if (kind !== 'vessel') return;
      setState(vesselLine(host.vessel()));
      paintVessel();
    },
    /** 本机页那一行开关了上报：抽屉开着就跟着变。 */
    healthChanged(view: HealthView | null | undefined) {
      if (kind === 'health' && view) showHealth(view);
    },
  };
}
