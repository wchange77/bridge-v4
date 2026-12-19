import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { parseOptions, variantsFor } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/options.mjs';
import { adhocPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/registry.mjs';
import { runPlan } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/run.mjs';

const expected = {
  send: '可确认发送',
  navigate: '可确认发送',
  read: '当前授权可阅读消息，不能发送。',
  view: '当前仅显示执行状态，消息正文已隐藏。',
  offline: '执行端离线，暂不能发送。',
  unknown: '上次执行结果未明，请在执行端核对。',
  pending: '查询原回执',
  revoked: '没有当前对话的访问权限，请核对授权。',
};
const options = parseOptions([
  '--case', Object.keys(expected).join(','), '--engine', 'chromium', '--theme', 'all',
  '--platform', 'all', '--viewport', '880x680,1180x810', ...process.argv.slice(2),
]);
assert(options.output && options.mode === 'check' && !options.compare, 'Supply an isolated --output directory');
const definition = adhocPage(fileURLToPath(new URL('./messages-page.tsx', import.meta.url)));
definition.name = 'crush-messages';
definition.real = 'BridgeShares, BridgeMessages, navigation, presentation and local pending receipt state';
definition.notCovered = 'Synthetic read-only bridge. Packaged tests cover confirmation and dispatch.';
const readyMessage = page => page.getByTestId('bridge-messages').locator('article, [role="status"]')
  .filter({ hasNotText: '正在核对设备授权' }).first().waitFor();
const readyShares = page => page.getByTestId('bridge-shares').getByText('公开项目验证').waitFor();
definition.ready = async page => {
  await page.locator('[data-testid="bridge-shares"], [data-testid="bridge-messages"]').first().waitFor();
  if (await page.getByTestId('bridge-shares').count()) await readyShares(page);
  else await readyMessage(page);
};
definition.check = async (page, { case: scenario, capture }) => {
  const panel = page.getByTestId('bridge-messages');
  if (scenario === 'navigate') {
    const tasks = page.getByTestId('bridge-shares');
    assert(await tasks.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await tasks.getByRole('button', { name: '跨端对话' }).click();
    await readyMessage(page);
    assert.equal(await tasks.count(), 0);
  }
  const content = await panel.innerText();
  assert(content.includes(expected[scenario]), 'Missing state ' + scenario);
  assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'Horizontal overflow');
  const editor = panel.locator('textarea');
  const canSend = !['read', 'view', 'revoked'].includes(scenario);
  const canRead = !['view', 'revoked'].includes(scenario);
  assert.equal(await editor.count(), Number(canSend));
  assert.equal(await panel.locator('article').count(), Number(scenario !== 'revoked'));
  assert.equal(content.includes('请检查公开项目的构建结果。'), canRead);
  assert.equal(content.includes('构建已完成，所有检查通过。'), canRead && scenario !== 'unknown');
  const submit = panel.getByRole('button', { name: '核对并发送' });
  assert.equal(await submit.count(), Number(canSend));
  if (canSend) {
    assert(await submit.isDisabled());
    assert.equal(await editor.isDisabled(), scenario === 'pending');
    if (scenario !== 'pending') {
      await editor.fill('请继续核对公开项目。');
      assert.equal(await submit.isEnabled(), scenario === 'send' || scenario === 'navigate');
    }
  }
  if (scenario === 'navigate') {
    await capture('conversation');
    await panel.getByRole('button', { name: '共享任务' }).click();
    await readyShares(page);
    assert.equal(await panel.count(), 0);
    assert(!(await page.locator('body').innerText()).includes('请继续核对公开项目。'));
  }
};
const variants = variantsFor(definition, options);
const result = await runPlan({ pages: [{ definition, variants }] }, options);
console.log('UI_CHECK', result.status, result.variants.filter(v => v.status === 'passed').length, '/', variants.length);
console.log('Evidence', result.evidence);
assert.equal(result.status, 'passed');
assert.equal(result.variants.length, variants.length);
