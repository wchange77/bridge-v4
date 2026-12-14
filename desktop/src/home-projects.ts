import { knob, message, node } from './home-dom.ts';
import { taskDescription, sourceNotice, type TaskLookup } from './home-queue.ts';
import { checks, goalFields, guardComposition, type GoalDraft, type GoalInput } from './home-compose.ts';
import type { VesselView } from './home-logic.ts';
import { invoke } from './native.ts';
import type { VesselProjectRef } from './panel-logic.ts';

type Access = Pick<VesselView, 'local_execution' | 'sources' | 'scope' | 'configured' | 'connected' | 'endpoint' | 'member' | 'auth_expired' | 'revoked_projects' | 'notice'>;
const labels = { view: '查看', pull: '拉取', assign: '分派', start: '本机开工' };
type Ability = { available: boolean | null; reason?: string | null; checked_at?: number | null };
type Readiness = Record<keyof typeof labels, Ability> & { git_key_count?: number; recipients?: { member: string; access: string }[] | null };
type Project = VesselProjectRef & { path: string; local: boolean; bound: boolean; readiness?: Readiness };
type Pulled = { path: string; branch: string; updated: boolean; bound: boolean };

function describe(check?: Readiness) {
  return (Object.keys(labels) as (keyof typeof labels)[]).map(key => {
    const item = check?.[key];
    const ready = item?.available == null ? '待核对' : item.available ? '可用' : '不可用';
    const when = item?.checked_at ? ' · ' + new Date(item.checked_at * 1000).toLocaleTimeString() : '';
    const keys = key === 'pull' && check?.git_key_count !== undefined
      ? ' · 当前成员适用于此项目的公钥登记 ' + check.git_key_count + ' 枚' : '';
    return labels[key] + ' ' + ready + keys + (item?.reason ? '，' + item.reason : '') + when;
  }).join('  /  ');
}

const displayPath = (path: string) => path.replace(/^\\\\\?\\(?=[A-Za-z]:\\)/, '');

export function setupProjects(native: boolean, open: (path: string, branch: string) => void,
  send: (project: string, input: GoalInput, pending: HTMLElement,
    recheck?: ReturnType<typeof goalFields>['recheckTemplate']) => Promise<string | null>,
  recover: (project: string, pending: HTMLElement) => void,
  discuss?: (card: {scope: string; project: string; work_id: string}) => void) {
  const controls = document.getElementById('home-project-controls') as HTMLFieldSetElement;
  const status = document.getElementById('home-project-status')!;
  const list = document.getElementById('home-project-list')!;
  const connect = document.getElementById('home-project-connect')!;
  // local 只说明目录存在。只有拉取成功才知道这个目录确实来自对应仓库。
  const verified = new Map<string, Pulled & { repo: string }>();
  const drafts = new Map<string, GoalDraft>();
  const updateSource = new Map<string, () => void>();
  let owner: Access | null = null;
  let access = '';
  let online = false;
  let blocked = native ? '' : '请在舰桥桌面端查看项目。';
  let generation = 0;

  function clear(text: string) {
    generation++;
    verified.clear();
    updateSource.clear();
    list.replaceChildren();
    controls.disabled = false;
    status.textContent = text;
    status.dataset.tone = 'orange';
  }

  function sync(view: Access | null) {
    if (!native) return;
    if (view?.scope !== owner?.scope || view?.member !== owner?.member || view?.endpoint !== owner?.endpoint
      || !view?.configured || view.auth_expired) drafts.clear();
    for (const id of view?.revoked_projects ?? []) drafts.delete(id);
    const previous = owner;
    owner = view;
    for (const [project, update] of updateSource) {
      const current = view?.sources?.find(item => item.project === project);
      const old = previous?.sources?.find(item => item.project === project);
      if (current?.available !== old?.available || current?.complete !== old?.complete
        || current?.reason !== old?.reason || (!current?.available && current?.checked_at !== old?.checked_at)) update();
    }
    const next = view && JSON.stringify([view.scope, view.endpoint, view.member, view.configured,
      Boolean(view.auth_expired), view.revoked_projects ?? [], view.configured ? null : view.notice]);
    const changed = next !== access;
    if (!changed && online === view?.connected) return;
    online = Boolean(view?.connected);
    blocked = view?.auth_expired ? '舰艇授权已失效，请重新连接。'
      : view && !view.configured ? view.notice || '先连接舰艇，才能查看项目。' : '';
    connect.hidden = !view || (view.connected && !blocked);
    // 快照反映的是接卡连接。断线先清空，手动刷新仍可向舰艇重新核实授权。
    if (!online || blocked || (changed && access)) clear(blocked || (view && !view.connected
      ? '舰艇已断线，请检查连接后刷新。' : '连接或项目授权有变化，请刷新。'));
    access = next ?? '';
  }

  async function run<T>(text: string, request: () => Promise<T>, done: (value: T) => void, refreshOnError = false) {
    if (controls.disabled) return;
    const ticket = generation;
    controls.disabled = true;
    status.textContent = text;
    status.dataset.tone = 'muted';
    try {
      const value = await request();
      if (ticket !== generation) return;
      controls.disabled = false;
      done(value);
    } catch (error) {
      if (ticket !== generation) return;
      clear(message(error));
      // Git 凭据与清单授权分开。拉取失败后重查权限，避免沿用撤权前的行。
      if (refreshOnError) await load(undefined, message(error));
    }
  }

  function projectRow(row: Project, focus: boolean) {
    const { project_id: project, repo } = row;
    let path = row.path;
    const item = node('li', 'home-line');
    const details = node('div', 'home-row-text');
    const actions = node('div', 'home-drawer-acts');
    const directory = node('span', 'home-sub', (row.local ? '已有目录  ' : '建议目录  ') + displayPath(path));
    const ready = node('span', 'home-sub');
    const warning = node('span', 'home-hint');
    warning.dataset.tone = 'orange';
    const source = () => owner?.sources?.find(item => item.project === project);
    const stale = () => source()?.available === false;
    const note = node('span', 'home-hint');
    note.hidden = true;
    details.append(node('strong', '', project), node('span', 'home-sub', '仓库  ' + repo), directory, ready, warning, note);
    const pull = knob(row.local ? '更新' : '拉取到本机', 'home-button', () => {
      if (pull.disabled || stale()) return;
      const loading = row.local || verified.has(project) ? '正在更新' : '正在拉取';
      pull.textContent = loading + '…';
      return run(`${loading} ${project}…`, () => invoke<Pulled>('vessel_pull_project', { project, repo, path }), result => {
        verified.set(project, { ...result, repo });
        status.textContent = project + (result.updated ? ' 已更新' : ' 已是最新') + (result.bound ? '' : '，未自动关联接卡');
        status.dataset.tone = result.bound ? 'green' : 'orange';
        if (row.readiness) {
          row.readiness.pull = { available: true, checked_at: Math.floor(Date.now() / 1000) };
          row.readiness.start = { available: null, reason: '拉取后请重新核对' };
        }
        showLocal(result).focus();
        showReadiness();
      }, true);
    });
    pull.setAttribute('aria-label', pull.textContent + ' · ' + project);
    const compose = node('form', 'home-compose');
    compose.hidden = true;
    const goal = node('input', 'home-input');
    goal.required = true;
    goal.setAttribute('aria-label', '给 ' + project + ' 出卡');
    const check = node('select', 'home-input home-select');
    check.setAttribute('aria-label', '验收方式 · ' + project);
    for (const [id, label] of checks) {
      const option = node('option', '', label);
      option.value = id;
      check.append(option);
    }
    const assign = knob('分派任务', 'home-button', () => {
      compose.hidden = !compose.hidden;
      assign.setAttribute('aria-expanded', String(!compose.hidden));
      goal.placeholder = row.bound ? '写任务目标，或用 @成员 指定接卡人' : '@成员 任务目标。本机开工请先拉取并关联项目';
      if (!compose.hidden) { validate(); recover(project, fields.pending); goal.focus(); }
    });
    assign.setAttribute('aria-label', '分派任务 · ' + project);
    assign.setAttribute('aria-expanded', 'false');
    const submit = node('button', 'home-primary', '出卡');
    submit.type = 'submit';
    compose.append(goal, check, submit);
    const fields = goalFields(compose, goal, project, check, () =>
      row.bound && owner?.scope && owner.connected && !owner.auth_expired && !stale() && !owner.revoked_projects?.includes(project)
        ? { scope:owner.scope, project } : null);
    const problem = node('span', 'home-hint');
    problem.dataset.tone = 'orange';
    problem.setAttribute('role', 'status');
    const members = node('datalist');
    members.id = 'home-recipients-' + project;
    compose.append(members, problem);
    fields.restore(drafts.get(project));
    function validate() {
      const { input, error } = fields.read(owner?.member);
      const capability = input.to_member ? row.readiness?.assign : row.readiness?.start;
      const recipients = row.readiness?.recipients;
      const reason = error || (stale() ? '项目数据暂不可用，仅保留草稿。'
        : capability?.available === false ? capability.reason || '该动作暂不可用。'
        : !input.to_member && owner?.local_execution === false ? '此设备仅查看和分派，请指定收件人。'
        : !input.to_member && !row.bound ? '本机开工需要先关联项目。也可以指定收件人。'
        : input.to_member && recipients && !recipients.some(r => r.member === input.to_member)
          ? '请从当前项目允许的收件人中选择。' : '');
      submit.disabled = Boolean(reason);
      problem.textContent = reason;
      problem.hidden = !reason || !goal.value;
      return reason ? null : input;
    }
    function showReadiness() {
      ready.textContent = describe(row.readiness);
      const current = source();
      warning.textContent = current ? sourceNotice([current]) : '';
      warning.hidden = !warning.textContent;
      pull.disabled = stale() || row.readiness?.pull.available === false;
      members.replaceChildren(...(row.readiness?.recipients ?? []).map(({ member, access }) => {
        const item = node('option', '', access === 'owner' ? '所有者 · 可交回和合并' :
          access === 'merge' ? '可交回和合并' : '可交回，需他人合并');
        item.value = member;
        return item;
      }));
      fields.recipient.setAttribute('list', row.readiness?.recipients ? members.id : '');
      validate();
    }
    const verify = knob('核对条件', 'home-button', () => run('正在核对 ' + project + '…',
      () => invoke<Readiness>('vessel_project_readiness', { project, repo }), result => {
        if (result.view.available === false) {
          verified.delete(project);
          drafts.delete(project);
          updateSource.delete(project);
          item.remove();
          status.textContent = '该项目已不在授权列表中。';
          status.dataset.tone = 'orange';
          return;
        }
        row.readiness = result;
        showReadiness();
        status.textContent = '已核对 ' + project;
      }, true));
    verify.setAttribute('aria-label', '核对条件 · ' + project);
    updateSource.set(project, showReadiness);
    showReadiness();
    compose.oninput = () => {
      drafts.set(project, fields.draft());
      validate();
    };
    compose.onsubmit = async event => {
      event.preventDefault();
      if (controls.disabled || fields.composing()) return;
      const input = validate();
      if (!input) return;
      drafts.set(project, fields.draft());
      await run('正在出卡…', () => send(project, input, fields.pending, fields.recheckTemplate), work => {
        status.textContent = work ? '已为 ' + project + ' 出卡 · ' + work + (input.to_member && !row.bound
          ? '，可在网页「项目舱」跟进交回和验收。' : '') : '出卡未完成，已保留目标和验收方式。请查看提示后重试。';
        status.dataset.tone = work ? 'green' : 'orange';
        if (work) {
          drafts.delete(project);
          fields.restore();
          compose.hidden = true;
          assign.setAttribute('aria-expanded', 'false');
          assign.focus();
        }
      });
    };
    const lookup = node('form', 'home-compose home-task-lookup');
    lookup.hidden = true;
    const work = node('input', 'home-input');
    work.type = 'search';
    work.required = true;
    work.placeholder = '完整工作号，例如 wk-20261212-1027-abcd';
    work.setAttribute('aria-label', '工作号 · ' + project);
    const inspect = knob('查旧卡', 'home-button', () => {
      lookup.hidden = !lookup.hidden;
      inspect.setAttribute('aria-expanded', String(!lookup.hidden));
      if (!lookup.hidden) work.focus();
    });
    inspect.setAttribute('aria-label', '查旧卡 · ' + project);
    inspect.setAttribute('aria-expanded', 'false');
    const search = node('button', 'home-button', '按号查看');
    search.type = 'submit';
    const found = node('span', 'home-hint');
    found.setAttribute('role', 'status');
    lookup.append(work, search, found);
    const composing = guardComposition(lookup);
    let sequence = 0;
    work.oninput = () => { sequence++; found.textContent = ''; search.disabled = false; };
    lookup.onsubmit = async event => {
      event.preventDefault();
      const scope = owner?.scope;
      const work_id = work.value.trim();
      if (!scope || !work_id || search.disabled || composing()) return;
      const ticket = ++sequence;
      const active = () => ticket === sequence && owner?.scope === scope && lookup.isConnected;
      const missing = '暂不可查看，请核对工作号或稍后重试。';
      search.disabled = true;
      found.textContent = '正在查原卡…';
      try {
        const result = await invoke<TaskLookup>('vessel_task_lookup', { scope, project, work_id });
        if (!active()) return;
        if (result?.project === project && result.work_id === work_id) {
          found.textContent = taskDescription(result);
          if (discuss) found.append(knob('原卡讨论', 'home-button small', () => {
            if (active()) discuss({ scope, project, work_id });
          }));
        } else found.textContent = missing;
      } catch {
        if (active()) found.textContent = missing;
      } finally {
        if (active()) search.disabled = false;
      }
    };
    actions.append(pull, assign, verify, inspect);
    item.append(details, actions, compose, fields.templatePanel!, lookup);
    list.append(item);
    function showLocal(result: Pulled) {
      path = result.path;
      row.bound = result.bound;
      row.local = true;
      directory.textContent = '本机目录  ' + displayPath(result.path);
      note.hidden = false;
      note.textContent = result.branch + (result.bound ? ' · 已关联接卡' : ' · 已下载，未自动关联接卡。可在「本机」调整接卡项目。');
      note.dataset.tone = result.bound ? 'green' : 'orange';
      pull.textContent = '更新';
      pull.setAttribute('aria-label', '更新 · ' + project);
      const launch = knob('打开本机项目', 'home-primary', () => open(result.path, result.branch));
      launch.setAttribute('aria-label', '打开本机项目 · ' + project);
      actions.replaceChildren(pull, assign, verify, inspect, launch);
      return launch;
    }
    const copy = verified.get(project);
    const known = copy && row.local && copy.repo === repo && copy.path === path;
    const target = known ? showLocal({ ...copy, bound: row.bound }) : pull;
    if (known) copy.bound = row.bound;
    if (!known) verified.delete(project);
    if (focus) target.focus();
  }

  function load(wanted?: string, failedPull?: string) {
    if (controls.disabled) return;
    if (blocked) return clear(blocked);
    updateSource.clear();
    list.replaceChildren();
    return run('正在核实项目权限…', () => invoke<Project[]>('vessel_projects'), rows => {
      rows = rows.filter(row => row.readiness?.view.available !== false && !owner?.revoked_projects?.includes(row.project_id));
      for (const id of drafts.keys()) if (!rows.some(row => row.project_id === id)) drafts.delete(id);
      for (const id of verified.keys()) if (!rows.some(row => row.project_id === id)) verified.delete(id);
      status.textContent = failedPull || (!rows.length ? '当前账号没有可访问的项目。'
        : wanted && !rows.some(row => row.project_id === wanted) ? '该项目已不在授权列表中。'
        : `共 ${rows.length} 个项目`);
      if (failedPull) status.dataset.tone = 'orange';
      for (const row of rows) projectRow(row, row.project_id === wanted);
    });
  }

  document.getElementById('home-project-refresh')!.onclick = () => load();
  return { load, sync, boundPath: (id: string) => verified.get(id)?.bound ? verified.get(id)?.path : undefined };
}
