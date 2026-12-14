import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setupProjects } from './home-projects.ts';

test('舰艇项目只按点击拉取，打开核实后的目录，撤权或换号后丢弃迟到的结果', async (t) => {
  class Element extends EventTarget {
    dataset = {};
    textContent = '';
    className = '';
    value = '';
    hidden = false;
    isConnected = true;
    onsubmit?: (event: { preventDefault(): void }) => Promise<void>;
    disabled = false;
    children: Element[] = [];
    insertBefore(item: Element, before: Element) { this.children.splice(this.children.indexOf(before), 0, item); }
    append(...items: Element[]) { this.children.push(...items); }
    replaceChildren(...items: Element[]) { this.children = items; }
    setAttribute() {}
    focus() {}
    onclick() {}
    all(): Element[] { return [this, ...this.children.flatMap(item => item.all())]; }
  }
  const elements: Record<string, Element> = {};
  const getElementById = (id: string) => elements[id] ??= new Element();
  const checkout = ['D:', 'fixture', 'vessel', 'code'].join('\\');
  const row = { project_id: 'alpha', repo: 'code', path: checkout, local: true, bound: false };
  const view = { configured: true, connected: true, member: 'alice', scope: 'fixture-a' };
  const opened: string[] = [];
  const calls: unknown[][] = [];
  const result = { path: '\\\\?\\' + checkout, branch: 'dev', updated: true, bound: false };
  const allowed = { available: true, checked_at: 1_800_000_000 };
  const readiness = { view: allowed, pull: { available: false, reason: 'Git 未登记' },
    assign: allowed, start: { available: false, reason: '本机已满 16 项' },
    recipients: [{ member: 'alice', access: 'owner' }, { member: 'bob', access: 'handback' }] };
  let list = Promise.resolve([row]);
  let pull = Promise.resolve(result);
  function invoke(name: string, args: unknown) {
    calls.push([name, args]);
    if (name === 'vessel_task_lookup') return Promise.resolve({ project: 'alpha', work_id: 'wk-20261212-1027-abcd',
      goal: '原卡目标', stage: 'open', from_member: 'alice', to_member: 'bob', task: false });
    return name === 'vessel_projects' ? list : name === 'vessel_project_readiness' ? readiness : pull;
  }
  Object.assign(globalThis, { document: { createElement: () => new Element(), getElementById }, window: { __TAURI_INTERNALS__: { invoke } } });
  t.after(() => { Reflect.deleteProperty(globalThis, 'document'); Reflect.deleteProperty(globalThis, 'window'); });
  const assigned: string[] = [];
  const checks: (string | undefined)[] = [];
  const ui = setupProjects(true, (...args) => opened.push(...args), async (project, { goal, to_member, check }) => {
    assigned.push(project, (to_member ? '@' + to_member + ' ' : '') + goal);
    checks.push(check);
    return 'wk-20261212-1027-abcd';
  }, () => {});
  const rows = getElementById('home-project-list');
  const find = (label: string) => rows.all().find(item => item.textContent === label);
  ui.sync({ configured: false, connected: false });
  await ui.load();
  assert.match(getElementById('home-project-status').textContent, /先连接舰艇/);
  ui.sync({ configured: false, connected: false, notice: '舰艇拒绝了本机的设备授权' });
  assert.match(getElementById('home-project-status').textContent, /设备授权/);
  ui.sync(view);
  await ui.load();
  assert.deepEqual(calls.map(([name]) => name), ['vessel_projects']);
  assert.equal(find('打开本机项目'), undefined);
  async function assign(text: string, target = '') {
    const form = rows.all().find(item => item.className === 'home-compose')!;
    if (form.hidden) find('分派任务')!.onclick();
    form.children[0].value = target;
    form.children[1].value = text;
    await form.onsubmit!({ preventDefault() {} });
  }
  await assign('在本机做');
  assert.deepEqual(assigned, []);
  const selection = () => rows.all().find(item => item.className.includes('home-select'))!;
  assert.deepEqual(selection().children.map(item => item.value), ['', 'rust_workspace', 'desktop_npm', 'python_tests']);
  selection().value = 'rust_workspace';
  await assign('@bob ' + '测'.repeat(161));
  assert.deepEqual(assigned, []);
  assert.equal(selection().value, 'rust_workspace');
  await assign('@bob 加测试');
  assert.deepEqual(assigned, ['alpha', '@bob 加测试']);
  assert.deepEqual(checks, ['rust_workspace']);
  assert.equal(selection().value, '');
  const update = find('更新')!;
  await Promise.all([update.onclick(), update.onclick()]);
  assert.deepEqual(calls.slice(1), [['vessel_pull_project', { project: 'alpha', repo: row.repo, path: row.path }]]);
  assert.match(rows.all().map(item => item.textContent).join(''), /未.*关联.*接卡/);
  assert.ok(find('本机目录  ' + row.path));
  assert.equal(ui.boundPath('alpha'), undefined);
  find('打开本机项目')!.onclick();
  assert.deepEqual(opened, [result.path, result.branch]);
  await find('更新')!.onclick();
  assert.deepEqual(calls.at(-1), ['vessel_pull_project', { project: 'alpha', repo: row.repo, path: result.path }]);
  list = Promise.resolve([{ ...row, path: result.path }]);
  await ui.load();
  assert.ok(find('打开本机项目'));
  pull = Promise.reject('Git 门卫未接受本机 SSH 身份');
  await find('更新')!.onclick();
  assert.equal(rows.children.length, 1);
  assert.ok(find('分派任务'));
  assert.equal(find('打开本机项目'), undefined);
  assert.match(getElementById('home-project-status').textContent, /SSH/);
  list = Promise.resolve([]);
  pull = Promise.reject('项目授权已撤销');
  await find('更新')!.onclick();
  assert.equal(rows.children.length, 0);
  assert.equal(getElementById('home-project-status').textContent, '项目授权已撤销');
  list = Promise.resolve([{ ...row, local: false }]);
  const late = ui.load();
  ui.sync({ ...view, member: 'bob' });
  await late;
  assert.equal(rows.children.length, 0);
  await ui.load();
  pull = Promise.resolve({ ...result, bound: true });
  const pending = find('拉取到本机')!.onclick();
  ui.sync({ ...view, connected: false });
  await pending;
  assert.equal(rows.children.length, 0);
  assert.equal(ui.boundPath('alpha'), undefined);
  await getElementById('home-project-refresh').onclick();
  ui.sync(view);
  assert.ok(find('拉取到本机'));
  await find('拉取到本机')!.onclick();
  assert.equal(ui.boundPath('alpha'), result.path);
  await find('更新')!.onclick();
  assert.deepEqual(calls.at(-1), ['vessel_pull_project', { project: 'alpha', repo: row.repo, path: result.path }]);
  list = Promise.resolve([{ ...row, path: result.path, bound: true }]);
  await ui.load();
  assert.ok(find('打开本机项目'));
  await assign('在本机做');
  assert.deepEqual(assigned.slice(2), ['alpha', '在本机做']);
  assert.equal(checks.at(-1), undefined);
  selection().value = 'python_tests';
  await assign('检查目录');
  assert.equal(checks.at(-1), 'python_tests');
  await find('核对条件')!.onclick();
  assert.deepEqual(calls.at(-1), ['vessel_project_readiness', { project: 'alpha', repo: 'code' }]);
  const detail = rows.all().map(item => item.textContent).join('');
  assert.match(detail, /查看 可用.*拉取 不可用，Git 未登记.*分派 可用.*本机开工 不可用，本机已满 16 项/);
  assert.ok(find('更新')!.disabled);
  const before = assigned.length;
  await assign('自己开工', 'alice');
  await assign('目标', 'carol');
  assert.equal(assigned.length, before);
  await assign('🚄'.repeat(160), 'bob');
  assert.deepEqual(assigned.slice(before), ['alpha', '@bob ' + '🚄'.repeat(160)]);
  assert.match(getElementById('home-project-status').textContent, /wk-20261212-1027-abcd/);
  const lookup = rows.all().find(item => item.className.includes('home-task-lookup'))!;
  find('查旧卡')!.onclick();
  const [work, , found] = lookup.children;
  work.value = 'wk-20261212-1027-abcd';
  await lookup.onsubmit!({ preventDefault() {} });
  assert.deepEqual(calls.at(-1), ['vessel_task_lookup', { project: 'alpha', scope: 'fixture-a', work_id: work.value }]);
  assert.match(found.textContent, /原卡目标.*只有讨论/);
  work.value = 'wk-20261212-1028-abcd';
  await lookup.onsubmit!({ preventDefault() {} });
  assert.match(found.textContent, /暂不可查看/);
  ui.sync({ ...view, sources: [{ project: 'alpha', available: false, complete: false, checked_at: 1800000000, reason: '断线' }] });
  const oldCount = assigned.length;
  await assign('不可发送', 'bob');
  assert.equal(assigned.length, oldCount);
  assert.match(rows.all().map(item => item.textContent).join(''), /旧结果，只读/);
  ui.sync({ ...view, revoked_projects: ['alpha'] });
  assert.equal(ui.boundPath('alpha'), undefined);
  assert.equal(rows.children.length, 0);
  list = Promise.resolve([]);
  await ui.load();
  assert.match(getElementById('home-project-status').textContent, /没有可访问的项目/);
});
