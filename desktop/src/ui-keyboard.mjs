import assert from 'node:assert/strict';
import { auditA11y } from './ui-guards.mjs';

export async function tabTo(page, target) {
  for (let i=0;i<120;i++) {
    if (await target.evaluate((node) => node === document.activeElement)) return;
    await page.keyboard.press('Tab');
  }
  throw new Error('Not reachable by Tab: ' + target);
}

export async function keyboardDesktop(page) {
  const checks = [];
  const command = page.getByRole('combobox', { name:'查找工作树、Skill、差异或面板' });
  const open = async (text,option,shortcut='Control+k') => {
    await page.keyboard.press(shortcut);
    await command.waitFor();
    assert(await command.evaluate((node) => node === document.activeElement));
    await page.keyboard.type(text);
    const entry = page.getByRole('option', { name:option });
    await entry.waitFor();
    for (let n=0; (await entry.getAttribute('aria-selected')) !== 'true'; n+=1) {
      assert(n<24);
      await page.keyboard.press('ArrowDown');
    }
    await page.keyboard.press('Enter');
    await command.waitFor({ state:'hidden' });
    await page.locator('#palette-results li').first().waitFor({ state:'detached' });
  };
  checks.push(await auditA11y(page));
  await open('src-1',/工作树 · src-1/);
  assert.equal(await page.locator('[data-row-key="session:1"]').getAttribute('aria-pressed'),'true');
  await open('@review',/@review/, 'Meta+k');
  assert.equal(await page.locator('.skill-chip').textContent(),'@review');
  assert(await page.locator('#prompt').evaluate((node) => node === document.activeElement));
  await open('file-101',/Diff · src\/file-101/);
  await page.locator('#git-diff').getByText('diff --git a/src/file-101.ts b/src/file-101.ts').waitFor();
  await open('公开文档交接单',/Handover · 公开文档交接单/);
  await page.getByRole('dialog',{ name:'交接单 · 三动作审批' }).waitFor();
  checks.push(await auditA11y(page));
  await page.keyboard.press('Escape');
  await open('recall rc-aaaa1111bbbb2222',/Recall · rc-aaaa1111bbbb2222/);
  await page.locator('#catalog-results .recall-body').waitFor();
  checks.push(await auditA11y(page));
  await page.keyboard.press('Escape');
  await open('Calls', 'Calls 时间线');
  const calls = page.locator('#calls-dialog');
  const cards = calls.locator('.call-entry');
  await cards.first().waitFor();
  await tabTo(page,cards.first());
  await page.keyboard.press('j');
  assert(await cards.nth(1).evaluate((node) => node === document.activeElement));
  await page.keyboard.press('k');
  assert(await cards.first().evaluate((node) => node === document.activeElement));
  await page.keyboard.press('Control+k');
  await command.waitFor();
  checks.push(await auditA11y(page));
  await page.keyboard.press('Escape');
  await command.waitFor({ state:'hidden' });
  assert(await cards.first().evaluate((node) => node === document.activeElement));
  const inspect = calls.getByRole('button',{ name:'查看人工确认' }).first();
  await tabTo(page,inspect);
  await page.keyboard.press('Enter');
  const approval = page.getByRole('dialog',{ name:'人工确认' });
  await approval.waitFor();
  assert.equal(await approval.locator('#approve-button').isHidden(),true);
  checks.push(await auditA11y(page));
  await page.keyboard.press('Control+k');
  assert(await command.isHidden());
  await page.keyboard.press('Escape');
  await approval.waitFor({ state:'hidden' });
  await calls.waitFor();
  assert(await inspect.evaluate((node) => node === document.activeElement));
  await page.keyboard.press('Escape');
  const brake = page.locator('#stop-all');
  await tabTo(page,brake);
  await page.keyboard.press('Enter');
  await approval.waitFor();
  assert(await approval.getByRole('button',{ name:'取消', exact:true }).evaluate((node) => node === document.activeElement));
  await page.keyboard.press('Shift+Tab');
  assert(await approval.getByRole('button',{ name:'确认' }).evaluate((node) => node === document.activeElement));
  await page.keyboard.press('Tab');
  await page.keyboard.press('Escape');
  await approval.waitFor({ state:'hidden' });
  assert(await brake.evaluate((node) => node === document.activeElement));
  assert(!(await page.evaluate(() => window.__bridgeSmoke.map(([name]) => name))).includes('terminal_stop'));
  return checks;
}

export async function panelDesktop(page) {
  const trace = () => page.evaluate(() => window.__bridgeSmoke);
  const finish = async (id) => {
    await page.keyboard.press('Escape');
    await page.locator(id).waitFor({ state:'hidden' });
  };
  await page.locator('#handover-open').click();
  const review = page.locator('#handover-dialog');
  await review.getByText('公开文档交接单',{exact:true}).waitFor();
  assert.equal(await review.locator('#handover-clean-preview').textContent(),'');
  async function cut(line) {
    await review.getByLabel('起始行').fill(String(line));
    await review.getByLabel('结束行').fill(String(line));
    await review.getByRole('button',{ name:'提交结构化动作' }).click();
  }
  await cut(2);
  const annotations = review.locator('.handover-ann');
  await annotations.first().waitFor();
  await cut(2);
  await annotations.nth(1).waitFor();
  await annotations.first().focus();
  await page.keyboard.press('a');
  await page.keyboard.press('j');
  await page.keyboard.press('a');
  await review.getByText(/划掉区间重叠/).waitFor();
  assert(await review.locator('#handover-finalize').isDisabled());
  assert(!(await trace()).some(([type]) => type === 'vessel_handover_decide'));
  await review.getByRole('button',{ name:'撤销' }).click();
  await review.getByLabel('正文预览').selectOption('clean');
  assert(!(await review.locator('#handover-clean-preview').textContent()).includes('待删除的旧步骤'));
  await review.getByRole('button',{ name:'重做' }).click();
  assert(await review.locator('#handover-finalize').isDisabled());
  await review.getByRole('button',{ name:'撤销' }).click();
  await review.getByLabel('按动作筛选').selectOption('pending');
  assert.equal(await annotations.count(),1);
  await review.getByRole('button',{ name:'按需召回全文' }).click();
  await review.getByText('VESSEL_RECALL_CHUNK_1',{ exact:true }).waitFor();
  await review.getByLabel('本页关键词').fill('_');
  await review.getByText('1/3 命中',{ exact:true }).waitFor();
  await review.getByRole('button',{ name:'下一处命中' }).click();
  await review.getByText('2/3 命中',{ exact:true }).waitFor();
  await review.getByRole('button',{ name:'加载下一段' }).click();
  await review.getByText('1/4 命中',{ exact:true }).waitFor();
  await review.getByRole('button',{ name:'上一段' }).click();
  await review.getByText('1/3 命中',{ exact:true }).waitFor();
  assert.equal((await trace()).filter(([type]) => type === 'vessel_recall').length,2);
  await review.getByRole('button',{ name:'写入审批' }).click();
  await review.getByText(/已写入审批/).waitFor();
  assert.equal((await trace()).filter(([type]) => type === 'vessel_handover_decide').length,1);
  await finish('#handover-dialog');

  await page.locator('#stop-all').click();
  await page.getByRole('button',{ name:'取消并查看相关 Calls' }).click();
  const calls = page.locator('#calls-dialog');
  await calls.getByText('需复核',{ exact:true }).waitFor();
  assert.equal(await calls.locator('#calls-work-id').inputValue(),'wk-20261202-2100-abd0');
  assert(!(await trace()).some(([type]) => type === 'terminal_stop'));
  await calls.locator('summary').first().click();
  assert(await calls.locator('.call-entry').first().isHidden());
  await calls.locator('summary').first().click();
  await page.evaluate(() => {
    Object.defineProperty(navigator,'clipboard',{ value:{ writeText:async (text) => { window.copiedSummary = text; } } });
  });
  await calls.getByRole('button',{ name:'复制脱敏摘要' }).click();
  assert.match(await page.evaluate(() => window.copiedSummary),/本机清理\tconfirm/);
  assert.doesNotMatch(await page.evaluate(() => window.copiedSummary),/duplicate\.bin|fixture|bulk_clean_batch/);
  await finish('#calls-dialog');

  await page.locator('#net-control').click();
  const net = page.locator('#net-dialog');
  await net.getByText('已核验 · 当前出口符合固定基线。').waitFor();
  assert.match(await net.locator('.latency-chart li').first().textContent(),/OPENAI-B112/);
  await page.evaluate(() => {
    const ipc = window.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    ipc.invoke = (command,args) => command === 'local_net_status' ? Promise.reject('fixture offline') : invoke(command,args);
  });
  await net.locator('#net-refresh').click();
  await net.getByText(/当前出口未核验/).waitFor();
  await finish('#net-dialog');
  return { batonbox:'staging, undo, redo, conflict, filter, commit', recallReads:2, calls:'group, redacted export, read-only link', network:'ranked, degraded' };
}
