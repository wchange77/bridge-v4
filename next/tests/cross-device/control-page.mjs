import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { parseOptions, variantsFor } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/options.mjs';
import { adhocPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/registry.mjs';
import { runPlan } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/run.mjs';

const expected = {
  host: '本机提供', viewer: '等待配对', waiting: '等待主机', navigate: '本机提供',
  empty: '尚无已授权方向', denied: '私有用户、私有项目和受保护目录不能参与远控。',
  pair: '请核对两端短码', offline: '主机最多保留原终端 90 秒', frozen: '画面未更新，输入已暂停',
  terminal: '已连接，输入暂停', revoked: '没有当前方向的访问权限',
  paint: '已连接，输入暂停', file: '核对并接收', background: '正在共享屏幕 2',
};
const options = parseOptions([
  '--case', Object.keys(expected).join(','), '--engine', 'chromium', '--theme', 'all',
  '--platform', 'all', '--viewport', '720x620,1180x810', ...process.argv.slice(2),
]);
assert(options.output && options.mode === 'check' && !options.compare);
const definition = adhocPage(fileURLToPath(new URL('./control-page.tsx',import.meta.url)));
definition.name = 'crush-control';
definition.real = 'BridgeShares, BridgeControl, rendering and local controls';
definition.notCovered = 'Synthetic read-only states. No network or real desktop.';
definition.ready = async page => {
  await page.locator('[data-testid="bridge-shares"], [data-testid="bridge-control"]').first().waitFor();
};
definition.check = async (page, { case: scenario, capture }) => {
  const panel = page.getByTestId('bridge-control');
  const button = name => panel.getByRole('button', { name, exact:true });
  if (scenario === 'navigate') {
    await page.getByTestId('bridge-shares').getByRole('button', { name:'远程控制' }).click();
  }
  await panel.getByRole('heading', { name:'远程控制', exact:true }).waitFor();
  await panel.getByText(expected[scenario],{exact:false}).first().waitFor();
  assert.doesNotMatch(await panel.innerText(), /crush\.control\./);
  assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1), 'Horizontal overflow');
  if (['paint','file','frozen'].includes(scenario)) {
    await page.waitForFunction(() => document.querySelector('[data-testid="control-screen"]')?.width === 640);
    if (scenario === 'frozen') assert(await button('启用输入').isDisabled());
    else await page.waitForFunction(() => Array.from(document.querySelectorAll('button')).some(el =>
      el.textContent.includes('启用输入') && !el.disabled));
    assert.equal(await button('核对并接收').count(),Number(scenario === 'file'));
    assert.equal(await button('核对并保存').count(),0);
    if (scenario === 'file') assert(await button('核对并接收').evaluate(el => el.getBoundingClientRect().bottom <= innerHeight));
  }
  if (scenario === 'terminal' || scenario === 'paint') {
    const media = panel.getByTestId(scenario === 'terminal' ? 'control-terminal' : 'control-screen');
    if (scenario === 'terminal') await media.locator('.xterm-rows').getByText('fixed echo').first().waitFor();
    await page.keyboard.press('Tab');
    await media.focus();
    await page.waitForFunction(() => {
      const element = document.activeElement;
      return element?.matches('[role="application"]:focus-visible') && getComputedStyle(element).boxShadow !== 'none';
    });
  }
  if (scenario === 'revoked') {
    assert.equal(await button('重新配对').count(),0);
    assert.equal(await button('启用输入').count(),0);
    assert.equal(await panel.locator('[role="application"]').count(),0);
  }
  if (scenario === 'pair') {
    assert.equal(await panel.getByTestId('control-code').innerText(),'12345ABCDE');
    assert.equal(await button('核对短码').count(),1);
  } else assert.equal(await panel.getByTestId('control-code').count(),0);
  if (scenario === 'host') {
    const display = panel.getByRole('combobox',{ name:'共享显示器' });
    await display.selectOption('2');
    assert.equal(await display.inputValue(),'2');
    const quality = panel.getByRole('combobox',{ name:'画质' });
    await quality.selectOption('economy');
    assert.equal(await quality.inputValue(),'economy');
    for (const box of await panel.getByRole('checkbox').all()) assert.equal(await box.isChecked(),false);
    assert(await button('提供连接').isEnabled());
  }
  if (scenario === 'viewer' || scenario === 'waiting')
    assert.equal(await button('申请连接').isEnabled(),scenario === 'viewer');
  if (scenario === 'empty' || scenario === 'denied')
    assert.equal(await panel.locator('[aria-pressed], canvas, [role="application"]').count(),0);
  if (scenario === 'offline') {
    assert.equal(await button('重新配对').count(),1);
    assert.equal(await button('启用输入').count(),0);
  }
  if (scenario === 'background') assert(await button('共享任务').isEnabled());
  if (scenario === 'navigate') {
    await capture('control');
    await button('共享任务').click();
    await page.getByTestId('bridge-shares').getByText('公开项目验证').waitFor();
    assert.equal(await panel.count(),0);
  }
};
const variants = variantsFor(definition, options);
const result = await runPlan({ pages:[{ definition, variants }] }, options);
console.log('UI_CHECK',result.status,result.variants.filter(v => v.status === 'passed').length,'/',variants.length);
console.log('Evidence',result.evidence);
assert.equal(result.status,'passed');
assert.equal(result.variants.length,variants.length);
