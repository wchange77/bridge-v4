import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { parseOptions, variantsFor } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/options.mjs';
import { adhocPage } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/registry.mjs';
import { runPlan } from '../../.work/cindy-100/apps/desktop/scripts/ui-page/run.mjs';

const cases = ['off','private','empty','draft','dirty','parallel','paused','unknown','gate','commit','manual','blocked','done'];
const options = parseOptions(['--case',cases.join(','),'--engine','chromium','--theme','all',
  '--platform','all','--viewport','390x720,760x610,1180x810',...process.argv.slice(2)]);
assert(options.output && options.mode==='check' && !options.compare);
const definition=adhocPage(fileURLToPath(new URL('./workflow-page.tsx',import.meta.url)));
definition.name='crush-workflow';
definition.real='Workflow panel, branch editor, progress, receipts, keyboard and state-dependent controls';
definition.notCovered='Synthetic service replies. No native dialog, network or model calls.';
definition.ready=async page=>await page.getByTestId('workflow-panel').waitFor();
definition.check=async(page,{case:scenario,capture})=>{
  const panel=page.getByTestId('workflow-panel');
  const button=name=>panel.getByRole('button',{name,exact:true});
  const start=panel.locator('[data-workflow-start]');
  const node=role=>panel.locator('[data-workflow-step="'+role+'"]');
  if(['off','private'].includes(scenario)){
    await panel.getByText('工程协作暂不可用').waitFor();
    if(scenario==='private')await panel.getByText('已拦截私有内容',{exact:false}).waitFor();
    assert.equal(await start.count(),0);
  }else if(['draft','dirty','empty'].includes(scenario)){
    await start.waitFor();
    assert(await start.isDisabled());
    await panel.locator('textarea').fill('请检查这次修改，在 Windows 和 Mac 上验证。');
    if(scenario==='draft'){
      await button('跨引擎审查').click();
      await panel.locator('[data-branch="remote-win-laptop-codex"]').click();
      await panel.locator('[data-branch="remote-mac-codex"]').click();
      await button('串行').click();
      await panel.getByRole('button',{name:'提前 mac · Codex'}).click();
      assert((await panel.locator('.cw-checks .cw-target').first().textContent()).includes('mac'));
      await button('按依赖').click();
      assert(await start.isDisabled());
      await panel.getByRole('checkbox',{name:'验证 2 等待验证 1'}).check();
      await panel.getByTestId('workflow-graph').getByText('等待验证 1',{exact:true}).waitFor();
      assert(await start.isEnabled());
      assert(await panel.evaluate(root=>[root,root.querySelector('.cw-dependencies'),root.querySelector('.cw-graph')]
        .every(el=>el.scrollWidth<=el.clientWidth+2)),'Dependency graph overflows');
      await capture('dependencies');
      await button('并行').click();
      assert.equal(await panel.locator('.cw-dependencies').count(),0);
      await panel.getByText('执行后先由我复核').click();
      assert.equal(await panel.locator('.cw-node').count(),4);
      assert(await start.isEnabled());
      await capture('editor');
    }else assert(await start.isDisabled());
  }else{
    await panel.getByTestId('workflow-progress').waitFor();
    assert.equal(await panel.locator('[data-workflow-step]').count(),4);
    const action={parallel:'暂停',paused:'继续调度',unknown:'核对原回执',gate:'通过人工复核',commit:'确认工作树提交',
      manual:'采纳外部审查',blocked:'重新派发',done:'新一轮'}[scenario];
    await button(action).waitFor();
    assert(await button(action).isEnabled());
    if(scenario==='unknown'){
      assert.equal(await button('重新派发').count(),0);
      assert(await button('归档未明记录').isEnabled());
    }
    if(scenario==='gate')assert.equal(await node('analyze').getAttribute('aria-pressed'),'true');
    if(scenario==='manual')assert((await panel.getByTestId('workflow-detail').textContent()).includes('Orca'));
    await node(scenario==='commit'?'edit':'analyze').click();
    await panel.getByTestId('workflow-detail').locator('summary').first().click();
    await panel.getByText('执行者指纹',{exact:true}).waitFor();
    assert.equal(await node(scenario==='commit'?'edit':'analyze').getAttribute('aria-pressed'),'true');
    if(scenario==='done'){
      await node('verify').first().click();
      const tested=panel.getByTestId('workflow-verified');
      await tested.waitFor();
      assert((await tested.textContent()).includes('12 项'));
      const details=panel.getByTestId('workflow-detail').locator('details').first();
      if(!await details.evaluate(el=>el.open))await details.locator('summary').click();
      await panel.getByText('测试产物摘要',{exact:true}).waitFor();
      assert((await details.textContent()).includes('5'.repeat(64)));
      await capture('verification');
      await button('运行历史').click();
      await panel.getByText('最近运行').waitFor();
      await panel.locator('.cw-history').click();
      await panel.getByTestId('workflow-progress').waitFor();
    }
  }
  assert(await panel.evaluate(root=>[...root.querySelectorAll('.cw-actions button')].every(el=>{
    const bounds=el.getBoundingClientRect();
    return bounds.bottom<=root.getBoundingClientRect().bottom+1&&bounds.top>=root.getBoundingClientRect().top;
  })),'Actions outside the visible area');
  assert(await panel.evaluate(root=>[root,root.querySelector('.cw-body'),...root.querySelectorAll('.cw-node,.cw-card')]
    .every(el=>el.scrollWidth<=el.clientWidth+2)),'Horizontal overflow');
  assert(await panel.evaluate(el=>el.getBoundingClientRect().top>=0&&el.getBoundingClientRect().bottom<=innerHeight+1));
  await button('关闭工程协作').focus();
  await page.keyboard.press('Tab');
  assert(await panel.evaluate(el=>el.contains(document.activeElement)),'Focus escaped the dialog');
};
const variants=variantsFor(definition,options);
const result=await runPlan({pages:[{definition,variants}]},options);
console.log('UI_CHECK',result.status,result.variants.filter(v=>v.status==='passed').length,'/',variants.length);
console.log('Evidence',result.evidence);
assert.equal(result.status,'passed');
assert.equal(result.variants.length,variants.length);
