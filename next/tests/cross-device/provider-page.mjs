import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { parseOptions, variantsFor } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/options.mjs';
import { adhocPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/registry.mjs';
import { runPlan } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/run.mjs';

const expected = { early:'done', rejected:'rejected', expired:'expired', unrelated:'wait', closed:'wait', retry:'done' };
const options = parseOptions([
  '--case', Object.keys(expected).join(','), '--engine', 'chromium', '--theme', 'all',
  '--platform', 'all', '--viewport', '720x620,1180x810', ...process.argv.slice(2),
]);
assert(options.output && options.mode === 'check' && !options.compare);
const definition = adhocPage(fileURLToPath(new URL('./provider-page.tsx', import.meta.url)));
definition.name = 'provider-share-receipt';
definition.real = 'ProviderShareApplyDialog, user confirmation and decision routing';
definition.notCovered = 'Synthetic provider events only. No account, server or model.';
definition.ready = page => page.locator('[data-apply-state="ask"]').waitFor({ state: 'attached' });
definition.check = async (page, { case: scenario, capture }) => {
  const button = name => page.getByRole('button', { name, exact: true });
  const state = value => page.locator('[data-apply-state="' + value + '"]').waitFor({ state: 'attached' });
  const counters = () => page.evaluate(() => {
    const { sent, listening } = document.documentElement.dataset;
    return [Number(sent), Number(listening)];
  });
  assert.deepEqual(await counters(), [0, 0]);
  await button('发送申请').click();
  if (scenario === 'retry') {
    await state('error');
    assert.deepEqual(await counters(), [1, 0]);
    // Unstructured failures use the common localized fallback. Do not leak
    // exception text or show an untranslated IPC key in the retry dialog.
    const dialog = page.locator('[data-apply-state="error"]');
    await dialog.getByText('操作失败，请稍后重试。', { exact:true }).waitFor();
    assert.doesNotMatch(await dialog.innerText(), /ipcError\.|Synthetic send error/);
    await capture('error');
    await button('重试').click();
  }
  await state(expected[scenario]);
  assert.deepEqual(await counters(), [scenario === 'retry' ? 2 : 1, expected[scenario] === 'wait' ? 1 : 0]);
  if (expected[scenario] === 'done') {
    await button('新建任务').waitFor();
    await page.getByText('公开测试用户 已同意分享 Fixture Provider', { exact: false }).first().waitFor();
  } else {
    assert.equal(await button('新建任务').count(), 0);
  }
  if (expected[scenario] === 'wait') await page.getByTestId('provider-share-pairing-code').waitFor();
  if (scenario === 'closed') {
    await button('关闭窗口').click();
    await page.getByTestId('dialog-closed').waitFor();
    assert.deepEqual(await counters(), [1, 0]);
  }
};
const variants = variantsFor(definition, options);
const result = await runPlan({ pages:[{ definition, variants }] }, options);
console.log('UI_CHECK', result.status, result.variants.filter(v => v.status === 'passed').length, '/', variants.length);
console.log('Evidence', result.evidence);
assert.equal(result.status, 'passed');
assert.equal(result.variants.length, variants.length);
