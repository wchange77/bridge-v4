import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readFile, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { installDesktopFixture } from './e2e-fixture.mjs';
import { documentContrast } from './e2e-contrast.mjs';

const sizes = [[1440, 900], [1280, 800], [1024, 768], [390, 844]];
const button = (page, name) => page.getByRole('button', { name, exact: typeof name === 'string' });
const modal = (page, name) => page.getByRole('dialog', { name, exact: true });

async function focused(locator) {
  return locator.evaluate((element) => document.activeElement === element);
}

async function tabTo(page, locator) {
  await locator.waitFor();
  for (let tabs = 0; tabs < 120; tabs += 1) {
    if (await focused(locator)) {
      assert(await locator.evaluate((element) => element.matches(':focus-visible') && getComputedStyle(element).outlineStyle !== 'none'));
      return;
    }
    await page.keyboard.press('Tab');
  }
  assert.fail(`Unreachable by Tab: ${locator}`);
}

async function activate(page, locator) {
  await tabTo(page, locator);
  await page.keyboard.press('Enter');
}

async function type(page, locator, value) {
  await tabTo(page, locator);
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+a' : 'Control+a');
  await page.keyboard.insertText(value);
}

async function choose(page, locator, value, key) {
  await tabTo(page, locator);
  await page.keyboard.press(key);
  assert.equal(await locator.inputValue(), value);
}

async function trapped(page, dialog) {
  await dialog.waitFor();
  const active = () => dialog.evaluate((element) => element.contains(document.activeElement));
  assert(await active(), 'opening a dialog transfers focus');
  const length = await dialog.evaluate((element) => [...element.querySelectorAll('button, input, select, textarea, [tabindex]')]
    .filter((item) => item.tabIndex >= 0 && !item.matches(':disabled') && item.getClientRects().length).length);
  for (const key of ['Tab', 'Shift+Tab']) {
    for (let step = 0; step <= length; step += 1) {
      await page.keyboard.press(key);
      assert(await active(), `${key} escaped the dialog`);
    }
  }
}

async function escapeTo(page, dialog, opener) {
  await page.keyboard.press('Escape');
  await dialog.waitFor({ state: 'hidden' });
  if (opener) assert(await focused(opener), `focus did not return to ${opener}`);
}

async function audit(page, row, stage, out) {
  const dimensions = await page.evaluate(() => ({ viewport: innerWidth, document: document.documentElement.scrollWidth,
    dialogs: [...document.querySelectorAll('dialog:modal')].map(({ id, scrollWidth, clientWidth }) => ({ id, scrollWidth, clientWidth })) }));
  assert.equal(dimensions.document, dimensions.viewport, `${stage} causes horizontal scrolling`);
  assert(dimensions.dialogs.every(({ scrollWidth, clientWidth }) => scrollWidth <= clientWidth), JSON.stringify(dimensions.dialogs));
  const contrast = await page.evaluate(documentContrast);
  row.checks.push({ stage, ...contrast, width: dimensions.document });
  assert(contrast.count > 0, `${stage} has no measured contrast samples`);
  assert.deepEqual(contrast.failures, [], stage);
  const path = `${row.width}x${row.height}-${stage}.png`;
  await page.screenshot({ path: join(out, path), animations: 'disabled' });
  row.screenshots.push(path);
}

async function plain(page, row, out) {
  await page.getByRole('heading', { name: '指挥台', exact: true }).waitFor();
  await audit(page, row, 'browser', out);
  const chip = page.locator('.skill-chip');
  await activate(page, chip);
  const context = modal(page, '上下文');
  await trapped(page, context);
  await escapeTo(page, context, chip);
  await activate(page, chip);
  await type(page, page.locator('#context-value'), 'review');
  await activate(page, button(context, '应用'));
  await chip.getByText('@review').waitFor();
  await type(page, page.locator('#prompt'), '查看改动');
  await activate(page, button(page, '拟定动作'));
  await page.getByText('请选择下方快捷动作').waitFor();
  const netBench = button(page, '本机网络（VPS · Tailscale）');
  await activate(page, netBench);
  const netDialog = modal(page, '本机网络（VPS · Tailscale）');
  await trapped(page, netDialog);
  await escapeTo(page, netDialog, netBench);
  await activate(page, button(page.locator('nav'), '原生终端'));
  assert.equal(await page.locator('.compose-area').isVisible(), false);
}

async function goldAndProof(page, row, out) {
  const offer = button(page, '校验公开文档');
  const help = modal(page, '接单确认');
  await activate(page, offer);
  await help.getByText('owner/repo').waitFor();
  await help.getByText('验收通过').waitFor();
  await help.getByText('wk-20261202-2100-abd0').waitFor();
  await trapped(page, help);
  await audit(page, row, 'help-card', out);
  await escapeTo(page, help, offer);
  assert(!(await calls(page)).some(([command]) => command === 'vessel_accept'));
  await activate(page, offer);
  await activate(page, button(help, '确认接单'));
  await offer.waitFor({ state: 'hidden' });
  const next = button(page, '复核发布说明');
  await activate(page, next);
  await choose(page, help.getByLabel('本机隔离执行方式'), 'cage', 'ArrowDown');
  await activate(page, button(help, '确认接单'));
  const cage = modal(page, '固定出口');
  await trapped(page, cage);
  await activate(page, button(cage, '读取当前出口'));
  await page.waitForFunction(() => document.getElementById('fixed-ip')?.value === '8.8.4.4' && document.getElementById('fixed-asn')?.value === '15169');
  await type(page, cage.getByLabel('公网 IP'), '203.0.113.17');
  await type(page, cage.getByLabel('ASN'), '64512');
  await tabTo(page, cage.getByRole('checkbox'));
  await page.keyboard.press('Space');
  await audit(page, row, 'cage', out);
  await activate(page, button(cage, '继续'));
  await next.waitFor({ state: 'hidden' });
  assert.deepEqual((await calls(page)).filter(([command]) => command === 'vessel_accept').map(([, runner]) => runner), [
    { kind: 'orca', partner: 'codex' }, { kind: 'cage', fixed: { ip: '203.0.113.17', asn: 64512 }, exclusive: true },
  ]);
  await page.locator('#pow-count').getByText('4 / 4').waitFor();
  assert.deepEqual(await page.locator('#evidence [data-passed=true]').evaluateAll((lamps) => lamps.map((lamp) => [lamp.dataset.proof,
    lamp.querySelector('.visually-hidden').textContent])), ['ancestry', 'tests', 'scope', 'review'].map((light) => [light, '，已通过']));
  await audit(page, row, 'workbench-proof', out);
}

async function catalogFlow(page, row, out) {
  const open = page.locator('#catalog');
  const catalog = modal(page, '智力中枢');
  await activate(page, open);
  await trapped(page, catalog);
  await type(page, catalog.getByLabel('检索词'), 'deploy');
  await activate(page, button(catalog, '查询'));
  await catalog.getByText('公开指引').waitFor();
  await activate(page, button(catalog, '按需召回全文'));
  await catalog.getByText('VESSEL_RECALL_CHUNK_1', { exact: false }).waitFor();
  await activate(page, button(catalog, '加载下一段'));
  await catalog.getByText('VESSEL_RECALL_CHUNK_2_DONE', { exact: false }).waitFor();
  const source = catalog.getByLabel('只读来源');
  await choose(page, source, 'tree', 'ArrowDown');
  await activate(page, button(catalog, '读取'));
  await catalog.getByText('Guide / Deploy', { exact: false }).waitFor();
  await choose(page, source, 'skills', 'ArrowDown');
  await activate(page, button(catalog, '读取'));
  await tabTo(page, catalog.getByRole('checkbox', { name: 'review · 1.2.3 · MIT' }));
  await page.keyboard.press('Space');
  await activate(page, button(catalog, '生成同步清单'));
  await audit(page, row, 'skills-lock', out);
  const [download] = await Promise.all([page.waitForEvent('download'), activate(page, button(catalog, '导出 skills.lock'))]);
  assert.equal(download.suggestedFilename(), 'skills.lock');
  const file = join(out, `${row.width}x${row.height}-skills.lock`);
  await download.saveAs(file);
  assert.deepEqual(JSON.parse(await readFile(file, 'utf8')), { format_version: 1, skills: [{ id: 'review', version: '1.2.3', license: 'MIT', sha256: 'a'.repeat(64) }] });
  await choose(page, source, 'radar', 'ArrowDown');
  await activate(page, button(catalog, '读取'));
  await catalog.getByText('Library release').waitFor();
  await escapeTo(page, catalog, open);
}

const calls = (page) => page.evaluate(() => window.__bridgeSmoke);
const approval = (page) => modal(page, '人工确认');

async function healthAndClean(page, row, out) {
  const settingsButton = button(page, '本机设置');
  const settings = modal(page, '本机设置');
  await activate(page, settingsButton);
  await trapped(page, settings);
  const healthButton = button(settings, '设备健康上报');
  await activate(page, healthButton);
  const health = modal(page, '设备健康上报');
  await trapped(page, health);
  const preview = await health.locator('#health-json').textContent();
  assert(!preview.includes('-52.9'));
  assert.deepEqual(JSON.parse(preview), { status: 'online', disks: [{ used_pct: null, used: null, total: null, free: null }] });
  await health.getByText(/CPU 4 核 · 内存 —/).waitFor();
  assert(!(await calls(page)).some(([command]) => command === 'vessel_health_set'));
  await tabTo(page, health.getByRole('checkbox'));
  await page.keyboard.press('Space');
  await health.getByText('已开启 · 连接期间上报').waitFor();
  await audit(page, row, 'health', out);
  await tabTo(page, health.getByRole('checkbox'));
  await page.keyboard.press('Space');
  await health.getByText('当前关闭').waitFor();
  await escapeTo(page, health, healthButton);

  const cleanButton = button(settings, '清理目录白名单');
  const clean = modal(page, '本机清理授权');
  await activate(page, cleanButton);
  const roots = clean.getByLabel('公开资料目录白名单');
  assert.equal(await roots.inputValue(), '/fixture/public');
  await type(page, roots, '/fixture/public\n/fixture/archives');
  await audit(page, row, 'whitelist', out);
  await activate(page, button(clean, '保存'));
  await activate(page, button(approval(page), '确认'));
  await page.getByText('已保存本机白名单').waitFor();
  await escapeTo(page, settings, settingsButton);

  const card = button(page, '清理金卡 · 1 个文件');
  const before = (await calls(page)).length;
  await activate(page, card);
  await approval(page).getByText(/BLAKE2b/).waitFor();
  await approval(page).getByText(/批量清理命中多步门卫预警/).waitFor();
  await trapped(page, approval(page));
  await audit(page, row, 'clean-preview', out);
  await escapeTo(page, approval(page), card);
  await page.waitForFunction(() => window.__bridgeSmoke.some(([command]) => command === 'clean_cancel'));
  assert.deepEqual((await calls(page)).slice(before), [['clean_cancel', 'fixture-ticket']]);
  await activate(page, card);
  await activate(page, button(approval(page), '确认'));
  await card.waitFor({ state: 'hidden' });
  await activate(page, settingsButton);
  await activate(page, cleanButton);
  assert.equal(await roots.inputValue(), '/fixture/public\n/fixture/archives');
  await activate(page, button(clean, '撤回授权'));
  await page.getByText('已撤回本机清理授权').waitFor();
  await escapeTo(page, settings, settingsButton);
  await activate(page, button(page, '恢复记录'));
  await activate(page, button(page, 'fixture-cleanup · 1 个文件'));
  await activate(page, button(approval(page), '确认'));
  await page.getByText('已恢复到原路径').waitFor();
  assert.deepEqual((await calls(page)).filter(([cmd]) => ['vessel_health_set', 'clean_configure', 'clean_execute', 'clean_undo'].includes(cmd)), [
    ['vessel_health_set', true], ['vessel_health_set', false],
    ['clean_configure', { enabled: true, roots: ['/fixture/public', '/fixture/archives'] }],
    ['clean_execute', 'fixture-ticket', true],
    ['clean_configure', { enabled: false, roots: ['/fixture/public', '/fixture/archives'] }], ['clean_undo', 'fixture-key'],
  ]);
}

async function incCapabilitiesFlow(page, row, out) {
  // 1. Item 4: Read-only tool summary card + Karpo Diff explain
  await page.locator('#tool-summary').getByText('2 文件 · +18 / -4').waitFor();
  await page.locator('#tool-summary').getByText('npm test').waitFor();
  await page.locator('#tool-summary').getByText('测试通过').waitFor();

  const explainBtn = page.locator('#explain-diff');
  await activate(page, explainBtn);
  const explainBox = page.locator('#diff-explain');
  await explainBox.getByText('局域网小模型').waitFor();
  await explainBox.getByText('中风险').waitFor();
  await explainBox.getByText(/多步门卫二次确认/).waitFor();
  await audit(page, row, 'diff-explain', out);
  await activate(page, page.locator('#diff-explain-toggle'));
  assert.equal(await page.locator('#diff-explain-body').isVisible(), false);
  await activate(page, page.locator('#diff-explain-close'));
  await explainBox.waitFor({ state: 'hidden' });

  // 2. Item 2 + 3: agy partner option + agy delegate modal + local_recall pagination
  const settingsBtn = button(page, '本机设置');
  const settingsDialog = modal(page, '本机设置');
  await activate(page, settingsBtn);
  await type(page, settingsDialog.getByLabel('公开项目目录'), '/fixture/public-repo');
  await choose(page, settingsDialog.getByLabel('自由身伙伴'), 'gemini', 'ArrowDown');
  await choose(page, settingsDialog.getByLabel('自由身伙伴'), 'agy', 'ArrowDown');
  await activate(page, button(settingsDialog, '应用'));

  const agyOpen = page.locator('#agy-delegate-open');
  const agyDialog = modal(page, 'Antigravity (agy) 派活');
  await activate(page, agyOpen);
  await trapped(page, agyDialog);
  await agyDialog.getByText('已就绪 · 1.5.2-fixture').waitFor();
  await choose(page, agyDialog.getByLabel('运行模式'), 'delegate', 'ArrowDown');
  await type(page, agyDialog.getByLabel('任务指令'), '复核公开工程模块');
  await activate(page, button(agyDialog, '派发 agy -p 子代理'));
  await approval(page).getByText(/外包 agy -p 整机子代理/).waitFor();
  await activate(page, button(approval(page), '确认'));
  await agyDialog.getByText(/agy 子代理外包摘要/).waitFor();
  await activate(page, button(agyDialog, '按需召回全文'));
  await agyDialog.getByText('LOCAL_RECALL_PART_1', { exact: false }).waitFor();
  await activate(page, button(agyDialog, '加载下一段'));
  await agyDialog.getByText('LOCAL_RECALL_PART_2_END', { exact: false }).waitFor();
  await audit(page, row, 'agy-delegate', out);
  await escapeTo(page, agyDialog, agyOpen);

  // 3. Item 1: Batonbox 3-action review & one-click strip finalize
  const handoverOpen = page.locator('#handover-open');
  const handoverDialog = modal(page, '交接单 · 三动作审批');
  await activate(page, handoverOpen);
  await trapped(page, handoverDialog);
  await handoverDialog.getByText('待删除的旧步骤').waitFor();
  assert.equal(await handoverDialog.locator('#handover-lines textarea').count(), 0);
  await type(page, handoverDialog.getByLabel('起始行'), '2');
  await type(page, handoverDialog.getByLabel('结束行'), '2');
  await activate(page, button(handoverDialog, '提交结构化动作'));
  await handoverDialog.getByText('L2', { exact: true }).waitFor();
  await choose(page, handoverDialog.getByLabel('受限审批动作'), 'comment', 'ArrowDown');
  await type(page, handoverDialog.getByLabel('起始行'), '1');
  await type(page, handoverDialog.getByLabel('结束行'), '1');
  await type(page, handoverDialog.getByLabel('动作文本'), '补充评审意见');
  await activate(page, button(handoverDialog, '提交结构化动作'));
  await handoverDialog.getByText('补充评审意见').waitFor();
  await choose(page, handoverDialog.getByLabel('受限审批动作'), 'insert', 'ArrowDown');
  await type(page, handoverDialog.getByLabel('起始行'), '0');
  await type(page, handoverDialog.getByLabel('动作文本'), '顶部补充前置核验');
  await activate(page, button(handoverDialog, '提交结构化动作'));
  await handoverDialog.getByText('首行前插入').waitFor();
  await handoverDialog.locator('.handover-ann').nth(0).getByRole('button', { name: '接受', exact: true }).click();
  await handoverDialog.locator('.handover-ann').nth(2).getByRole('button', { name: '接受', exact: true }).click();
  await audit(page, row, 'handover-review', out);
  await activate(page, button(handoverDialog, '一键去标定稿'));
  await approval(page).getByText(/一键去标定稿/).waitFor();
  await activate(page, button(approval(page), '确认'));
  await handoverDialog.getByText(/定稿 SHA-256：cccc/).waitFor();
  const finalizedText = await handoverDialog.locator('#handover-final-text').textContent();
  assert.equal(finalizedText, '顶部补充前置核验\n# 交接清单\n保留的验收步骤');
  await escapeTo(page, handoverDialog, handoverOpen);

  // 4. Item 5: Calls audit timeline (local + vessel switch)
  const callsOpen = page.locator('#calls-open');
  const callsDialog = modal(page, 'Calls 审计时间线');
  await activate(page, callsOpen);
  await trapped(page, callsDialog);
  await callsDialog.getByText('bulk_clean_batch').waitFor();
  await choose(page, callsDialog.getByLabel('审计来源'), 'vessel', 'ArrowDown');
  await callsDialog.getByText('bulk_read_then_egress').waitFor();
  await audit(page, row, 'calls-timeline', out);
  await escapeTo(page, callsDialog, callsOpen);
}

async function netFlow(page, row, out) {
  const netOpen = button(page, '本机网络');
  const netDialog = modal(page, '本机网络（VPS · Tailscale）');
  await activate(page, netOpen);
  await trapped(page, netDialog);
  await netDialog.getByText('127.0.0.1:7897').waitFor();
  await netDialog.getByText('检测到 Tailscale Exit-Node 已开启').waitFor();
  assert.equal(await netDialog.getByRole('button', { name: /\bdown\b|停用/i }).count(), 0);
  await audit(page, row, 'net-panel', out);

  await choose(page, netDialog.getByLabel('选择 OPENAI 节点'), 'OPENAI-A', 'ArrowDown');
  const switchBtn = button(netDialog, '切换 OPENAI 节点');
  await activate(page, switchBtn);
  await approval(page).getByText(/Claude Cage.*熔断/).waitFor();
  await trapped(page, approval(page));
  await escapeTo(page, approval(page), switchBtn);
  assert(!(await calls(page)).some(([cmd]) => cmd === 'local_proxy_select'));

  await activate(page, switchBtn);
  await activate(page, button(approval(page), '确认'));
  await page.waitForFunction(() => window.__bridgeSmoke.some(([cmd]) => cmd === 'local_proxy_select'));

  await activate(page, button(netDialog, 'Ping ubuntu'));
  await page.waitForFunction(() => window.__bridgeSmoke.some(([cmd, kind]) => cmd === 'local_tailscale_probe' && kind === 'ping'));

  await activate(page, button(netDialog, '清除 Exit-Node'));
  await activate(page, button(approval(page), '确认'));
  await page.waitForFunction(() => window.__bridgeSmoke.some(([cmd, action]) => cmd === 'local_tailscale_heal' && action === 'clear_exit'));
  await netDialog.locator('#net-warnings').waitFor({ state: 'hidden' });

  await escapeTo(page, netDialog, netOpen);
  assert.deepEqual((await calls(page)).filter(([cmd]) => ['local_proxy_select', 'local_tailscale_probe', 'local_tailscale_heal'].includes(cmd)), [
    ['local_proxy_select', 'OPENAI', 'OPENAI-A', true],
    ['local_tailscale_probe', 'ping', '100.64.0.1'],
    ['local_tailscale_heal', 'clear_exit'],
  ]);
}

async function perfAndDiffFlow(page) {
  // 1. Virtual-scrolling diff: 2,500 lines stay colored with bounded DOM nodes
  const diff = page.locator('#git-diff');
  await page.waitForFunction(() => document.getElementById('git-diff')?.dataset.virtual === 'true');
  const initialDiff = await diff.evaluate((el) => ({
    rows: el.querySelectorAll('[data-line]').length,
    kinds: [...new Set([...el.querySelectorAll('[data-line]')].map((node) => node.dataset.line))].sort(),
    scrollHeight: el.scrollHeight,
  }));
  assert(initialDiff.rows > 0 && initialDiff.rows < 80, `Expected bounded virtual rows, got ${initialDiff.rows}`);
  assert.deepEqual(initialDiff.kinds, ['add', 'del', 'hunk', 'meta', 'text']);
  assert(initialDiff.scrollHeight >= 2500 * 20, `Expected 2500-line scrollHeight, got ${initialDiff.scrollHeight}`);

  await diff.evaluate((el) => { el.scrollTop = 25000; });
  await page.waitForFunction(() => [...document.querySelectorAll('#git-diff [data-line]')].some((node) => /line 1250$/.test(node.textContent ?? '')));
  const scrolledDiff = await diff.evaluate((el) => ({
    rows: el.querySelectorAll('[data-line]').length,
    line1250Kind: [...el.querySelectorAll('[data-line]')].find((node) => /line 1250$/.test(node.textContent ?? ''))?.dataset.line ?? null,
    line1251Kind: [...el.querySelectorAll('[data-line]')].find((node) => /line 1251$/.test(node.textContent ?? ''))?.dataset.line ?? null,
  }));
  assert(scrolledDiff.rows > 0 && scrolledDiff.rows < 80, `Expected bounded scrolled rows, got ${scrolledDiff.rows}`);
  assert.equal(scrolledDiff.line1250Kind, 'text');
  assert.equal(scrolledDiff.line1251Kind, 'add');
  await diff.evaluate((el) => { el.scrollTop = 0; });
  await page.waitForFunction(() => [...document.querySelectorAll('#git-diff [data-line]')].some((node) => node.textContent === '+public fixture'));

  // 2. Event-driven terminal-output push & zero 75ms idle polling
  const readsBefore = await page.evaluate(() => window.__bridgeCounts.terminal_read);
  await page.waitForTimeout(260);
  const readsAfterIdle = await page.evaluate(() => window.__bridgeCounts.terminal_read);
  assert.equal(readsAfterIdle, readsBefore, `Unexpected idle terminal_read polling: ${readsBefore} -> ${readsAfterIdle}`);
  await page.evaluate(() => {
    const base = new TextEncoder().encode('\x1b[32mfixture native PTY\x1b[0m').length;
    const pushed = Array.from(new TextEncoder().encode('\r\npushed-stream-ok'));
    window.__bridgeEmit('terminal-output', { id: 2, start: base, end: base + pushed.length, bytes: pushed });
    // Duplicate frame at same range must be ignored cleanly
    window.__bridgeEmit('terminal-output', { id: 2, start: base, end: base + pushed.length, bytes: pushed });
  });
  await page.getByText('pushed-stream-ok', { exact: true }).last().waitFor();

  // 3. desktop-dirty triggers snapshot sync on demand, and real Chromium offline->online transition triggers resync
  const snapsBefore = await page.evaluate(() => window.__bridgeCounts.desktop_snapshot);
  await page.evaluate(() => window.__bridgeEmit('desktop-dirty', 1));
  await page.waitForFunction((prev) => window.__bridgeCounts.desktop_snapshot > prev, snapsBefore);
  await page.waitForTimeout(200);
  await page.context().setOffline(true);
  await page.waitForFunction(() => navigator.onLine === false);
  const snapsBeforeReconnect = await page.evaluate(() => window.__bridgeCounts.desktop_snapshot);
  await page.context().setOffline(false);
  await page.waitForFunction(() => navigator.onLine === true);
  await page.waitForFunction((prev) => window.__bridgeCounts.desktop_snapshot > prev, snapsBeforeReconnect);
}

async function exercise(browser, base, out, row, native) {
  const { width, height } = row;
  const context = await browser.newContext({ viewport: { width, height }, acceptDownloads: true, serviceWorkers: 'block' });
  const foreign = (raw) => {
    const { origin, protocol } = new URL(raw);
    return ['http:', 'https:'].includes(protocol) && origin !== base.origin ? origin : null;
  };
  context.on('request', (request) => {
    const origin = foreign(request.url());
    if (origin) row.crossOrigin.push(origin);
  });
  await context.route('**/*', (route) => {
    return foreign(route.request().url()) ? route.abort('blockedbyclient') : route.continue();
  });
  await context.routeWebSocket(/.*/, (socket) => {
    const endpoint = new URL(socket.url());
    endpoint.protocol = endpoint.protocol === 'wss:' ? 'https:' : 'http:';
    if (endpoint.origin !== base.origin) {
      row.crossOrigin.push(endpoint.origin);
      return socket.close();
    }
    socket.connectToServer();
  });
  try {
    const page = await context.newPage();
    page.setDefaultTimeout(7000);
    page.on('console', (message) => { if (message.type() === 'error') row.consoleErrors.push(message.text()); });
    page.on('pageerror', (error) => row.consoleErrors.push(error.message));
    if (native) await page.addInitScript(installDesktopFixture);
    await page.goto(new URL('#workbench', base).href);
    if (native) {
      await page.getByText('Cage 0.2.4 可更新').waitFor();
      await page.getByText('fixture native PTY', { exact: true }).last().waitFor();
      await activate(page, page.locator('#terminal'));
      assert(await focused(page.locator('#terminal .xterm-helper-textarea')));
      await page.locator('#terminal-keys').waitFor();
      await page.keyboard.press('Shift+Escape');
      assert(await focused(page.locator('#terminal')));
      await perfAndDiffFlow(page);
      await goldAndProof(page, row, out);
      await catalogFlow(page, row, out);
      await healthAndClean(page, row, out);
      await incCapabilitiesFlow(page, row, out);
      await netFlow(page, row, out);
      await audit(page, row, 'restored', out);
    } else {
      await plain(page, row, out);
    }
  } finally {
    await context.close();
  }
}

export async function runMatrix(viewports = sizes) {
  const modulePath = process.env.BRIDGE_PLAYWRIGHT_MODULE;
  const { chromium } = await import(modulePath ? pathToFileURL(modulePath).href : 'playwright');
  const base = new URL(process.env.BRIDGE_DESKTOP_PREVIEW ?? 'http://127.0.0.1:31420/');
  assert(['127.0.0.1', 'localhost', '[::1]'].includes(base.hostname) && !base.username && !base.password, 'Use an isolated loopback preview');
  const out = process.env.BRIDGE_E2E_OUT ?? await mkdtemp(join(tmpdir(), 'bridge-desktop-e2e-'));
  await mkdir(out, { recursive: true });
  const browser = await chromium.launch({ args: ['--no-proxy-server'], downloadsPath: out });
  const rows = [];
  try {
    for (const [width, height] of viewports) {
      const row = { width, height, checks: [], screenshots: [], consoleErrors: [], crossOrigin: [], failures: [] };
      rows.push(row);
      for (const native of [false, true]) {
        try { await exercise(browser, base, out, row, native); }
        catch (error) { row.failures.push({ mode: native ? 'tauri-fixture' : 'browser', message: error.message }); }
      }
      if (!row.failures.length && !row.consoleErrors.length && !row.crossOrigin.length) console.log(`PASS ${width}x${height}`);
    }
  } finally {
    await browser.close();
    await writeFile(join(out, 'e2e-report.json'), JSON.stringify({ schema: 1, rows }, null, 2) + '\n');
    console.log(`Desktop E2E report ${join(out, 'e2e-report.json')}`);
  }
  assert.deepEqual(rows.flatMap(({ width, failures, consoleErrors, crossOrigin }) =>
    [...failures.map(({ mode, message }) => `${width} ${mode}: ${message}`), ...consoleErrors, ...crossOrigin]), []);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await runMatrix();
