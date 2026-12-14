import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';
import { parseVesselJoinConfig } from './panel-logic.ts';
import { assertBoundary, auditA11y, watchUiBoundaries } from './ui-guards.mjs';

export function installOnboardingFixture() {
  const shell = window.__TAURI_INTERNALS__;
  const invoke = shell.invoke;
  const trace = { connections: [], model: 0, intent: 0 };
  window.onboardingTrace = trace;
  let connection;
  shell.invoke = (command, args) => {
    if (command === 'vessel_snapshot') return Promise.resolve({
      scope: connection ? 'fixture-onboarding' : null, configured: Boolean(connection), connected: Boolean(connection), projects: connection?.projects.map((p) => p.project_id) ?? [],
      help: [], cleanup: [],
      local_llm_url: connection?.local_llm_url ?? null,
      local_llm_model: connection?.local_llm_model ?? null,
    });
    if (command === 'vessel_connect') {
      trace.connections.push(args);
      connection = args.request;
      return Promise.resolve();
    }
    if (command === 'vessel_disconnect') { connection = undefined; return Promise.resolve(); }
    if (command === 'explain_local_diff') trace.model += 1;
    if (command === 'classify_intent') { trace.intent += 1; return Promise.resolve('manual'); }
    if (command === 'host_auto_discover') return Promise.resolve({
      orca: { installed: true, path: '/usr/local/bin/orca', install_url: 'https://github.com/stablyai/orca/releases' },
      cage: { installed: false, lock_present: false, path: null },
      agy: { installed: true, version: '1.5.2-fixture', acp_supported: true },
      repos: [{ name: 'local-demo', path: '/fixture/local-demo', branch: 'main', suite: 'cargo' }],
    });
    if (command === 'local_net_status') return Promise.resolve({
      host: 'fixture', source: 'local_cli', warnings: [], egress: {},
      proxy: { absent: true, available: false, listening: false, port: 0, groups: [], error: 'fixture optional tool missing' },
      tailscale: { installed: false, peers: [], error: 'fixture optional tool missing' },
    });
    return invoke(command, args);
  };
}

export async function auditPodOnboarding(page, { origin, project, key, canaries, branch, commit, offered, topics }) {
  const guide = page.locator('.vs-join-guide');
  const title = guide.locator('summary');
  const pack = guide.getByRole('button', { name: '复制入舰配置 JSON' });
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
  assert.equal(await guide.evaluate((node) => node.open), false);
  assert.equal(await page.locator('.pod-brand > svg[aria-hidden=true]').count(), 1);
  const overview = page.locator('.vs-overview');
  const digest = overview.locator('.vs-brief-data');
  assert.equal(await overview.getByText('项目权限', { exact: true }).count(), 0);
  await digest.getByText(branch, { exact: true }).waitFor();
  await digest.getByText(commit, { exact: true }).waitFor();
  await digest.getByText(offered, { exact: true }).waitFor();
  await digest.getByText(topics, { exact: true }).waitFor();
  await overview.getByRole('button', { name: '复制入舰配置', exact: true }).click();
  await overview.getByText('已复制入舰配置。', { exact: true }).waitFor();
  assert.equal(await guide.evaluate((node) => node.open), false);
  const quickJson = await clipboard();
  await title.focus();
  await page.keyboard.press('Enter');
  await pack.click();
  await guide.getByRole('status').getByText('已复制入舰配置。', { exact: true }).waitFor();
  const json = await clipboard();
  assert.deepEqual(JSON.parse(quickJson), JSON.parse(json));
  const parsed = parseVesselJoinConfig(json);
  assert.deepEqual(parsed, {
    endpoint: origin, clean_signing_key: key, intel_endpoint: null, local_llm_url: null, local_llm_model: null,
    projects: [{ project_id: project, repo: `mirror-${project}` }],
  });
  assert(canaries.every((value) => !json.includes(value)));
  const shown = await guide.textContent();
  assert(canaries.every((value) => !shown.includes(value)));
  for (const [name, value] of [['舰艇地址', origin], ['项目 ID', project], ['清理公钥', key]]) {
    await guide.getByRole('button', { name: `复制${name}`, exact: true }).click();
    await guide.getByRole('status').getByText(`已复制${name}。`, { exact: true }).waitFor();
    assert.equal(await clipboard(), value);
  }
  const overflow = await guide.evaluate((node) => ({
    document: Math.max(0, document.documentElement.scrollWidth - document.documentElement.clientWidth),
    card: Math.max(0, node.scrollWidth - node.clientWidth),
    controls: Array.from(node.querySelectorAll('button')).filter((button) => {
      const rect = button.getBoundingClientRect();
      return rect.left < 0 || rect.right > document.documentElement.clientWidth;
    }).length,
  }));
  assert.deepEqual(overflow, { document: 0, card: 0, controls: 0 });
  const contrast = await page.evaluate(documentContrast);
  assert(contrast.count > 0 && contrast.minimum >= 4.5);
  assert.deepEqual(contrast.failures, []);
  const a11y = await auditA11y(page);
  if (page.viewportSize().width === 390) {
    await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw new Error('Clipboard permission denied'); }; });
    await title.click();
    await overview.getByRole('button', { name: '复制入舰配置', exact: true }).click();
    const manual = guide.getByLabel('手动复制的入舰信息');
    await manual.waitFor();
    assert.deepEqual(parseVesselJoinConfig(await manual.textContent()), parsed);
    assert(await manual.evaluate((node) => node === document.activeElement));
  }
  return { json, overflow, a11y, minContrast: contrast.minimum };
}

export async function auditDialogDismissal(page) {
  const checked = [];
  for (const [launcher, name] of [
    ['vessel-control','vessel-config'], ['settings','preferences'], ['net-control','net-dialog'],
    ['calls-open','calls-dialog'], ['handover-open','handover-dialog'],
  ]) {
    const open = page.locator('#' + launcher);
    const dialog = page.locator('#' + name);
    const top = dialog.locator('button.dialog-dismiss');
    const bottom = dialog.locator('footer').getByRole('button', { name: /^(?:取消|关闭)$/ });
    const modes = [
      async () => {
        assert.equal(await top.getAttribute('type'), 'button');
        assert.equal(await top.getAttribute('aria-label'), '关闭');
        const { x, y, width, height } = await top.boundingBox();
        const box = await dialog.boundingBox();
        assert(width >= 28 && height >= 28 && y >= box.y && y - box.y < 32 &&
          box.x + box.width - (x + width) < 48, name + ' dismiss target');
        await auditA11y(page);
        await top.focus();
        await page.keyboard.press('Enter');
      },
      async () => bottom.click(),
      async () => page.keyboard.press('Escape'),
    ];
    for (const dismiss of modes) {
      await open.click();
      await dialog.waitFor();
      await dismiss();
      await dialog.waitFor({ state: 'hidden' });
      assert(await open.evaluate((node) => node === document.activeElement), name + ' restores focus');
    }
    checked.push(name);
  }
  const viewport = page.viewportSize();
  if (viewport.width === 390) {
    await page.setViewportSize({ width:320, height:450 });
    await page.locator('#vessel-control').click();
    await page.locator('#vessel-config[open]').waitFor();
    assert(await page.locator('#vessel-origin').evaluate((field) =>
      field.getBoundingClientRect().bottom <= field.form.querySelector('footer').getBoundingClientRect().top),
    'vessel address is visible above the footer at 320 x 450 CSS px');
    await page.keyboard.press('Escape');
    await page.setViewportSize(viewport);
  }
  return { checked, a11y:0, ...(viewport.width === 390 ? { zoomReflow:true } : {}) };
}

export async function auditPodStates(context, { origin, projects, key, canaries }) {
  const page = await context.newPage();
  const errors = [];
  let offlineExpected = false;
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() !== 'error') return;
    const path = new URL(message.location().url || origin).pathname;
    if ((/^\/(?:api\/vessel\/pod|v1\/projects\/beta\/threads)$/.test(path) && /503/.test(message.text())) ||
        (offlineExpected && message.text() === 'Failed to load resource: net::ERR_INTERNET_DISCONNECTED')) return;
    errors.push(message.text());
  });
  await page.addInitScript(watchUiBoundaries);
  await page.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
  let releaseCatalog;
  const firstCatalog = new Promise((resolve) => { releaseCatalog = resolve; });
  let empty = true, projectError = true, activityError = true;
  await page.route('**/api/vessel/pod*', async (route) => {
    if (!new URL(route.request().url()).searchParams.has('project')) {
      await firstCatalog;
      return route.fulfill({ json: { projects: empty ? [] : projects, owner:true } });
    }
    return projectError ? route.fulfill({ status:503, json:{ error:'fixture' } }) : route.fallback();
  });
  await page.route('**/v1/projects/beta/threads', (route) =>
    activityError ? route.fulfill({ status:503, json:{ error:'fixture' } }) : route.fallback());
  await page.route('**/api/vessel/join-info', (route) => route.fulfill({ json:{
    schema:'bridge-vessel-join-v1', vessel_url:origin,
    intel_url:origin + '?access_token=' + canaries.token,
    local_llm_url:origin + '/model', local_llm_model:'team/decision:v1', clean_signing_key:key,
    projects:projects.map(({ project_id }) => ({ project_id, repo:'mirror-' + project_id, ...canaries })), ...canaries,
  } }));
  const retry = page.getByRole('button', { name:'重试', exact:true });
  try {
    await page.goto(origin + '/vessel.html', { waitUntil:'domcontentloaded' });
    await page.getByText('正在加载项目目录。', { exact:true }).waitFor();
    releaseCatalog();
    await page.getByText('暂无已授权项目。请联系舰艇管理员授权。', { exact:true }).waitFor();
    empty = false;
    await retry.click();
    await page.getByText('舰艇未能提供当前项目，暂时无法加载，请重试。', { exact: true }).waitFor();
    assert.equal(await page.locator('.vs-brief-data').count(), 0);
    projectError = false;
    await retry.click();
    const digest = page.locator('.vs-brief-data');
    await digest.getByText('20', { exact: true }).waitFor();
    await page.locator('.vs-join-quick:enabled').waitFor();

    offlineExpected = true;
    await context.setOffline(true);
    await page.getByRole('link', { name:'beta', exact:true }).click();
    await page.getByText('网络已断开，暂时无法加载，请重试。', { exact: true }).waitFor();
    await context.setOffline(false);
    offlineExpected = false;
    await retry.click();
    await page.getByRole('heading', { name:'beta', exact:true }).waitFor();
    await digest.getByText('暂不可用', { exact:true }).waitFor();
    await digest.getByText('1', { exact:true }).waitFor();
    activityError = false;
    await page.getByRole('button', { name:'重试活动', exact:true }).click();
    await digest.getByText('20', { exact:true }).waitFor();
    await page.getByRole('button', { name:'复制入舰配置', exact:true }).click();
    await page.getByText('已复制入舰配置。', { exact:true }).waitFor();
    const json = await page.evaluate(() => navigator.clipboard.readText());
    assert(Object.values(canaries).every((value) => !json.includes(value)));
    assert.deepEqual(parseVesselJoinConfig(json), {
      endpoint:origin, clean_signing_key:key, intel_endpoint:null, local_llm_url:origin + '/model',
      local_llm_model:'team/decision:v1', projects:[{ project_id:'beta', repo:'mirror-beta' }],
    });
    await page.getByRole('button', { name:'查看分支', exact:true }).click();
    const branches = page.getByRole('tab', { name:'分支与 PoW' });
    assert.equal(await branches.getAttribute('aria-selected'), 'true');
    assert(await branches.evaluate((tab) => tab === document.activeElement));
    await assertBoundary(page);
    assert.deepEqual(errors, []);
    return { loading:true, empty:true, offlineRetry:true, apiRetry:true, partialRetry:true, publishedBundle:true, a11y:await auditA11y(page) };
  } finally {
    releaseCatalog();
    await context.setOffline(false);
    await page.close();
  }
}

export async function auditDesktopOnboarding(page, fromPod) {
  const control = page.locator('#vessel-control');
  const dialog = page.getByRole('dialog', { name: '连接舰艇' });
  const paste = dialog.locator('#vessel-join-json');
  const token = dialog.locator('#vessel-token');
  const model = dialog.locator('#vessel-local-model');
  const confirm = dialog.getByRole('button', { name: '连接', exact: true });
  const apply = dialog.getByRole('button', { name: '导入并回填' });
  const trace = () => page.evaluate(() => window.onboardingTrace);
  const connect = async () => {
    await token.fill('bvl_' + 'A'.repeat(43));
    await confirm.click();
  };

  await page.locator('#vessel-mode-hint').getByText('单机本地可用', { exact: false }).waitFor();
  await page.locator('#context-project-value').getByText('local-demo', { exact: true }).waitFor();
  await page.locator('#git-diff [data-line]').first().waitFor();
  await page.locator('#settings').click();
  const prefs = page.locator('#preferences');
  await prefs.waitFor();
  await prefs.locator('#mcp-endpoint').getByText('http://localhost:49199/mcp', { exact: true }).waitFor();
  await prefs.locator('#mcp-copy-config').click();
  await prefs.locator('#mcp-copy-status').getByText('已复制 MCP 配置', { exact: false }).waitFor();
  const copiedMcp = await page.evaluate(() => navigator.clipboard.readText());
  const mcpConfig = JSON.parse(copiedMcp);
  assert.equal(mcpConfig.mcpServers['bridge-desktop'].url, 'http://localhost:49199/mcp');
  const sample = 'fixture-'.repeat(4);
  assert.equal(mcpConfig.mcpServers['bridge-desktop'].headers.Authorization, 'Bearer ' + sample);
  assert(!(await page.evaluate(() => document.body.textContent ?? '')).includes(sample));
  await page.keyboard.press('Escape');
  await prefs.waitFor({ state: 'hidden' });
  const immediate = await page.locator('#explain-diff').evaluate((node) => {
    node.click();
    return document.querySelector('#diff-explain-summary').textContent;
  });
  assert.match(immediate, /已分析|已按/);
  await page.locator('#compose').evaluate((node) => node.requestSubmit());
  assert.equal((await trace()).model, 0);
  assert.equal((await trace()).intent, 0);
  await page.locator('#diff-explain-close').click();
  await page.locator('#net-control').click();
  await page.getByText('可选组件未启用', { exact: true }).waitFor();
  assert.equal(await page.locator('#net-egress-health').getAttribute('data-state'), 'idle');
  assert(!(await page.locator('#net-dialog').textContent()).includes('fixture optional tool missing'));
  await page.keyboard.press('Escape');

  await control.click();
  await paste.fill('{"token":"fixture"}');
  await apply.click();
  assert.equal(await paste.getAttribute('aria-invalid'), 'true');
  await dialog.getByText('请移除令牌', { exact: false }).waitFor();
  const config = JSON.parse(fromPod);
  config.intel_url = 'https://intel.example.test';
  config.projects.push({ project_id: 'extra', repo: 'docs-team/extra' });
  await paste.fill(JSON.stringify(config));
  await apply.click();
  assert.equal(await paste.getAttribute('aria-invalid'), null);
  assert.equal(await dialog.locator('#vessel-project-id-2').inputValue(), 'extra');
  assert.equal(await dialog.locator('#vessel-local').inputValue(), '');
  assert.equal(await dialog.locator('#vessel-clean-key').inputValue(), config.clean_signing_key);
  const a11y = await auditA11y(page);
  assert(await dialog.evaluate((node) => node.scrollWidth <= node.clientWidth));
  await dialog.locator('#vessel-local').fill('/fixture/repo');
  await dialog.locator('#vessel-local-2').fill('/fixture/extra');
  await connect();
  await page.getByRole('button', { name: '舰艇已连接', exact: true }).waitFor();
  assert.equal(await page.locator('#vessel-mode-guide').isHidden(), true);
  assert.equal(await dialog.isVisible(), false);
  const first = (await trace()).connections[0];
  assert.equal(first.request.local_llm_url, null);
  assert.equal(first.request.local_llm_model, null);
  assert.deepEqual(Object.keys(first.request).sort(), [
    'clean_signing_key', 'endpoint', 'intel_endpoint', 'local_llm_model', 'local_llm_url', 'member_token', 'projects', 'token',
  ]);
  assert.deepEqual(first.request.projects, config.projects.map((row, i) => ({ ...row, path: ['/fixture/repo','/fixture/extra'][i] })));
  assert.equal(await page.locator('#vessel-token').inputValue(), '');

  await control.click();
  await dialog.getByRole('button', { name: '断开' }).click();
  await page.locator('#vessel-mode-hint').getByText('单机本地可用', { exact: false }).waitFor();
  await control.click();
  const advanced = dialog.locator('#vessel-advanced');
  if (!(await advanced.evaluate((node) => node.open))) await advanced.locator('summary').click();
  const lanModel = 'http://' + [192, 168, 20, 5].join('.') + ':8009/v1/systemone';
  await model.fill(lanModel);
  await dialog.locator('#vessel-local-model-name').fill('team/decision:v1');
  await token.fill('bvl_' + 'A'.repeat(43));
  await token.press('Enter');
  assert.equal((await trace()).connections[1].request.local_llm_url, lanModel);
  assert.equal((await trace()).connections[1].request.local_llm_model, 'team/decision:v1');
  await page.getByRole('button', { name: '局域网小模型增强' }).click();
  await page.locator('#diff-explain-source').getByText('局域网小模型', { exact: true }).waitFor();
  assert.equal((await trace()).model, 1);
  return { importedProjects: 2, absentProxy: 'idle', offlineModelCalls: 0, offlineIntentCalls: 0, optInModelCalls: 1, a11y };
}
