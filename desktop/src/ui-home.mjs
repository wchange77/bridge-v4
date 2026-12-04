import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';
import { auditA11y } from './ui-guards.mjs';

const calls = (page) => page.evaluate(() => window.__bridgeSmoke.map(([command, ...args]) => [command, ...args]));
const called = async (page, command) => (await calls(page)).filter(([name]) => name === command);

// 首页：今天、抽屉、交回可撤销、全部按推荐、出卡、本机页一键配好 Orca。
export async function auditHome(page, { timed = false } = {}) {
  const gates = page.locator('#home-gate-list .home-gate');
  await gates.first().waitFor();
  assert.match(await page.locator('#home-headline').textContent(), /件事等你拍板/);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'no sideways scroll');
  const a11y = await auditA11y(page);
  const contrast = await page.evaluate(documentContrast);
  // 金卡是渐变底，量不了；量得了的都要够 4.5。
  assert(contrast.count > 30 && contrast.minimum >= 4.5, JSON.stringify(contrast.failures));
  assert.deepEqual(contrast.failures.filter((failure) => !failure.reason), []);

  const first = gates.first();
  const title = await first.locator('h3').textContent();
  const look = first.getByRole('button', { name: '看一眼' });
  await look.click();
  const drawer = page.locator('#home-drawer');
  await drawer.waitFor();
  assert.equal(await page.locator('#home-drawer-title').textContent(), title);
  assert.match(await page.locator('#home-sheet-bounds').textContent(), /Orca 默认跳过确认/);
  assert.match(await page.locator('#home-sheet-bounds').textContent(), /进不了主线/);
  // 它取过的知识：新的在前。
  assert.deepEqual(await page.locator('#home-sheet-used .home-sheet-text').allTextContents(), ['copywriting@1.2.0', '界面文案规范']);
  await page.keyboard.press('Escape');
  await drawer.waitFor({ state: 'hidden' });
  assert.equal(await page.evaluate(() => document.activeElement?.textContent), '看一眼');

  const undo = page.locator('#home-toast-undo');
  await first.getByRole('button', { name: /^交回/ }).click();
  await undo.waitFor();
  assert.match(await page.locator('#home-toast-text').textContent(), /5 秒后交回/);
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销' }).waitFor();
  assert.deepEqual(await called(page, 'card_hand_back'), []);

  let delay = null;
  if (timed) {
    const start = Date.now();
    await first.getByRole('button', { name: /^交回/ }).click();
    await page.waitForFunction(() => window.__bridgeSmoke.some(([name]) => name === 'card_hand_back'), null, { timeout: 9000 });
    delay = Date.now() - start;
    assert(delay >= 4500, `handed back after ${delay} ms`);
    await page.locator('#home-toast-text', { hasText: '已交回' }).waitFor();
  }

  const bulk = page.locator('#home-bulk');
  await bulk.click();
  assert.equal(await bulk.getAttribute('data-armed'), 'true');
  assert.match(await bulk.textContent(), /再点一下/);
  await bulk.click();
  await undo.waitFor();
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销' }).waitFor();
  assert.deepEqual(await called(page, 'card_nudge'), []);

  // 它问你：点选项就是回答。
  const question = gates.filter({ hasText: '快捷键用 Ctrl+K 还是 Ctrl+P？' });
  await question.getByRole('button', { name: 'Ctrl+K' }).click();
  await page.locator('#home-toast-text', { hasText: '记下了' }).waitFor();
  assert.deepEqual((await called(page, 'card_answer')).at(-1), ['card_answer', 'wk-20261204-0920-e2f5', 1, 'Ctrl+K']);
  await question.waitFor({ state: 'detached' });

  // 没有选项的：「写回答…」打开抽屉，光标落在回答框里。
  const open = gates.filter({ hasText: '要不要顺手把 TTL 的默认值改成 5 分钟？' });
  await open.getByRole('button', { name: '写回答…' }).click();
  await drawer.waitFor();
  const input = page.locator('#home-asks .home-answer-input');
  assert.equal(await input.evaluate((item) => item === document.activeElement), true);
  await input.fill('改成 5 分钟');
  await input.press('Enter');
  await page.locator('#home-asks', { hasText: '你答：改成 5 分钟' }).waitFor();
  assert.deepEqual((await called(page, 'card_answer')).at(-1), ['card_answer', 'wk-20261204-0910-c4d8', 1, '改成 5 分钟']);
  await page.keyboard.press('Escape');
  await drawer.waitFor({ state: 'hidden' });

  // 它想出卡：出，5 秒内可撤销；不出，马上记下。
  const proposal = gates.filter({ hasText: '请 bob 看一下焦点框的样式' });
  await proposal.getByRole('button', { name: /^出卡给 bob/ }).click();
  await undo.waitFor();
  assert.match(await page.locator('#home-toast-text').textContent(), /5 秒后出卡/);
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '没有出卡' }).waitFor();
  assert.deepEqual(await called(page, 'card_decide'), []);
  await proposal.getByRole('button', { name: '不出' }).click();
  await page.locator('#home-toast-text', { hasText: '没出这张卡' }).waitFor();
  assert.deepEqual(await called(page, 'card_decide'), [['card_decide', 'wk-20261204-0920-e2f5', 2, false]]);

  // 设备告警：严重的在前；「知道了」记下就拿掉，「看设备」打开舰艇网页的设备页。
  assert.equal(await page.getByRole('button', { name: '设备告警 2' }).count(), 1);
  const severe = gates.filter({ hasText: '舰艇主机的仓库盘用了 96%' });
  assert.equal(await severe.locator('.home-gate-tag').textContent(), '严重');
  assert.equal(await severe.getAttribute('data-error'), 'true');
  await severe.getByRole('button', { name: /^知道了/ }).click();
  await page.locator('#home-toast-text', { hasText: '记下了' }).waitFor();
  assert.deepEqual(await called(page, 'vessel_alert_ack'), [['vessel_alert_ack', 'c'.repeat(32)]]);
  await severe.waitFor({ state: 'detached' });
  await page.getByRole('button', { name: '设备告警 1' }).waitFor();
  await gates.filter({ hasText: 'desk（alice）的磁盘用了 91%' }).getByRole('button', { name: '看设备' }).click();
  await page.waitForFunction(() => window.__bridgeSmoke.some(([name, , where]) => name === 'vessel_open_web' && where === 'devices'));

  await page.locator('#home-goal').fill('补一条冒烟测试');
  await page.locator('#home-goal').press('Enter');
  await page.locator('#home-toast-text', { hasText: '卡出了' }).waitFor();
  assert.deepEqual((await called(page, 'card_create')).at(-1), ['card_create', 'alpha', '补一条冒烟测试']);
  assert.equal(await page.locator('#home-goal').inputValue(), '');

  await page.locator('.home-nav[data-page=local]').click();
  await page.locator('#home-setup-rows li').nth(3).waitFor();
  await page.locator('#home-setup', { hasText: '一键配好' }).click();
  // 一键配好不替你改 Codex 的设置：舰桥的工具要点它自己的按钮。
  await page.locator('#home-setup-summary', { hasText: '1 项要配' }).waitFor();
  assert.equal((await called(page, 'orca_set_up')).length, 1);
  assert.equal(await page.locator('#home-tools-hint').isVisible(), true);
  await page.getByRole('button', { name: '装进 Codex' }).click();
  await page.locator('#home-setup-summary', { hasText: '都配好了' }).waitFor();
  assert.equal((await called(page, 'card_tools_install')).length, 1);
  // 设备健康：在本机页一键开关，不弹窗；说清楚报什么。
  const health = page.locator('#home-local-groups .home-line', { hasText: '设备健康' });
  await health.getByRole('button', { name: '打开' }).click();
  await health.getByText(/开：每分钟报在线状态和主盘占用，不报路径和机器名/).waitFor();
  await health.getByRole('button', { name: '关掉' }).click();
  await health.getByText(/关：舰艇看不到这台的磁盘/).waitFor();
  assert.deepEqual(await called(page, 'vessel_health_set'), [['vessel_health_set', true], ['vessel_health_set', false]]);
  await page.locator('#home-local-groups .home-line', { hasText: '设备告警' }).getByText('1 条没处理，在「今天」里').waitFor();
  const local = await auditA11y(page);
  await page.locator('.home-nav[data-page=today]').click();
  await gates.first().waitFor();
  return { gates: await gates.count(), a11y: a11y.violations + local.violations, contrast: Number(contrast.minimum.toFixed(2)), delay };
}
