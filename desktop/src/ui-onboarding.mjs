import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';
import { parseVesselJoinConfig } from './panel-logic.ts';
import { auditA11y } from './ui-guards.mjs';

export function installOnboardingFixture() {
  const shell = window.__TAURI_INTERNALS__;
  const invoke = shell.invoke;
  const trace = { connections: [], model: 0, intent: 0 };
  window.onboardingTrace = trace;
  let connection;
  shell.invoke = (command, args) => {
    if (command === 'vessel_snapshot') return Promise.resolve({
      configured: Boolean(connection), connected: Boolean(connection), projects: connection?.projects.map((p) => p.project_id) ?? [],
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
    if (command === 'local_net_status') return Promise.resolve({
      host: 'fixture', source: 'local_cli', warnings: [], egress: {},
      proxy: { absent: true, available: false, listening: false, port: 0, groups: [], error: 'fixture optional tool missing' },
      tailscale: { installed: false, peers: [], error: 'fixture optional tool missing' },
    });
    return invoke(command, args);
  };
}

export async function auditPodOnboarding(page, { origin, project, key, canaries }) {
  const guide = page.locator('.vs-join-guide');
  const title = guide.locator('summary');
  const pack = guide.getByRole('button', { name: '复制入舰配置 JSON' });
  const clipboard = () => page.evaluate(() => navigator.clipboard.readText());
  assert.equal(await guide.evaluate((node) => node.open), false);
  await title.focus();
  await page.keyboard.press('Enter');
  await pack.click();
  await guide.getByRole('status').getByText('已复制入舰配置。', { exact: true }).waitFor();
  const json = await clipboard();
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
    await pack.click();
    const manual = guide.getByLabel('手动复制的入舰信息');
    await manual.waitFor();
    assert.deepEqual(parseVesselJoinConfig(await manual.textContent()), parsed);
    assert(await manual.evaluate((node) => node === document.activeElement));
  }
  return { json, overflow, a11y, minContrast: contrast.minimum };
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

  await page.getByText('单机 · 本地自由身', { exact: true }).waitFor();
  await page.locator('#git-diff [data-line]').first().waitFor();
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
  await connect();
  await dialog.getByRole('alert').getByText('请填写每个项目的本机仓库目录', { exact: false }).waitFor();
  assert.equal((await trace()).connections.length, 0);
  const a11y = await auditA11y(page);
  assert(await dialog.evaluate((node) => node.scrollWidth <= node.clientWidth));
  await dialog.locator('#vessel-local').fill('/fixture/repo');
  await dialog.locator('#vessel-local-2').fill('/fixture/extra');
  await confirm.click();
  await page.getByRole('button', { name: '舰艇已连接', exact: true }).waitFor();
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
  await page.getByText('单机 · 本地自由身', { exact: true }).waitFor();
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
