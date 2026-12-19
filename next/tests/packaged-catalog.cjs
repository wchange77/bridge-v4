'use strict';
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

module.exports = async function catalog({currentPage, workspace, until, observations, restart}) {
  assert.equal(__filename, '/qa/packaged-catalog.cjs');
  assert.equal(workspace, '/home/test/public-repo');
  assert.equal(process.env.HOME, '/home/test');
  assert.deepEqual(Object.keys(require('node:os').networkInterfaces()).filter(name => name !== 'lo'), []);
  const sha = value => createHash('sha256').update(value).digest('hex');
  const inputs = JSON.parse(fs.readFileSync('/qa/market/packages.json', 'utf8'));
  const ids = Object.keys(inputs).sort();
  assert.equal(ids.length, 41);
  assert.equal(sha(JSON.stringify(inputs, ids)), 'b574416cc1d70f0ea724a1b9180e4171df8ede1c22e50858fcb7dc3b740b73af');
  const added = ids.filter(id => id !== 'crush-net-kit');
  assert.equal(added.length, 40);
  const page = currentPage();
  page.setDefaultTimeout(15000);
  assert.ok(await page.evaluate(() => window.electronAPI.saveDisplayLanguage('zh-CN')));
  await page.reload();
  const button = page.locator('[data-crush-management-open]:visible').first();
  await button.waitFor({timeout:30000});
  const roster = () => currentPage().evaluate(() => window.electronAPI.ghosts.listSync().ghosts.map(g => ({
    id: g.manifest.id, enabled: g.enabled, version: g.manifest.version, tools: (g.manifest.tools ?? []).length,
    digest: g.installedPackageSha256,
  })));
  const initial = await until(async () => {
    const rows = await roster();
    return rows.length === 8 && rows.every(r => r.enabled) && rows;
  }, 20000, 'bundled roster');
  assert.equal(initial.find(g => g.id === 'crush-net-kit').digest, inputs['crush-net-kit']);
  const combined = initial.map(p => p.id).concat(added).sort();
  const checkAll = async () => {
    const rows = await roster();
    assert.deepEqual(rows.map(g => g.id).sort(), combined);
    assert.ok(initial.every(g => rows.some(r => r.id === g.id && r.enabled && r.digest === g.digest)));
    assert.ok(added.every(id => rows.some(r => r.id === id && !r.enabled && r.digest === inputs[id])));
    assert.equal(rows.filter(r => ids.includes(r.id)).reduce((sum,g) => sum + g.tools, 0), 148);
    const status = await currentPage().evaluate(() => window.electronAPI.crushPlugins('read'));
    assert.equal(status.unreadable, 0);
    assert.deepEqual(status.plugins.map(p => p.extension.id).sort(), combined);
    assert.equal(status.plugins.filter(p => p.state === 'disabled').length, 40);
    assert.equal(status.plugins.filter(p => p.extension.launch === 'resident').length, 5);
  };
  try {
    for (const [n, id] of added.entries()) {
      const file = path.join(workspace, id + '.crush');
      fs.copyFileSync('/qa/market/' + id + '.crush', file, fs.constants.COPYFILE_EXCL);
      const digest = sha(fs.readFileSync(file));
      assert.equal(digest, inputs[id]);
      const dialogs = page.getByRole('alertdialog');
      await dialogs.waitFor({state:'hidden'});
      const inspected = await page.evaluate(async p => {
        const x = await window.electronAPI.ghosts.inspect(p);
        return {id: x.manifest.id, version: x.manifest.version, digest: x.packageSha256};
      }, file);
      assert.equal(inspected.id, id);
      assert.equal(inspected.digest, digest);
      assert.match(inspected.version, /^\d+\.\d+\.\d+$/);
      const decision = page.evaluate(async ([file, digest]) => {
        const {ghost} = await window.electronAPI.ghosts.install(file, {enable:false, expectedPackageSha256:digest});
        return [ghost.manifest.id, ghost.enabled];
      }, [file,digest]);
      const dialog = dialogs.filter({hasText:/crush · /}).filter({hasText:inspected.version});
      const install = dialog.getByRole('button', {name:/^(安装|Install)$/});
      await Promise.race([decision.then(() => {throw Error('Missing consent for ' + id);}), install.waitFor()]);
      assert.equal((await roster()).some(r => r.id === id), false);
      await install.click();
      await dialog.waitFor({state:'hidden'});
      assert.deepEqual(await decision, [id,false]);
      if ((n + 1) % 10 === 0) console.log('qa-catalog accepted', n + 1);
    }
    await checkAll();
    await button.click();
    const panel = page.locator('[data-crush-management]');
    await panel.getByRole('tab', {name:'插件', exact:true}).click();
    const runtime = panel.getByTestId('crush-runtime-panel');
    const list = runtime.getByRole('listitem');
    await until(async () => await list.count() === combined.length, 15000, 'all extensions');
    assert.equal(await list.getByRole('button', {name:/^配置 /}).count(), combined.length);
    assert.deepEqual((await list.locator('details dl dd:first-of-type').allTextContents()).sort(), combined);
    await panel.getByRole('button', {name:'常驻', exact:true}).click();
    assert.equal(await list.count(), 5);
    assert.equal(await runtime.locator('li[data-state="disabled"]').count(), 5);
    await panel.getByRole('button', {name:'插件工具台与市场'}).click();
    const desk = page.getByTestId('crush-catalog');
    const cards = desk.locator('[data-crush-card]');
    const shown = () => cards.evaluateAll(nodes => nodes.map(n => n.dataset.crushCard).sort());
    await until(async () => await cards.count() === combined.length, 15000, 'workbench');
    assert.deepEqual(await shown(), combined);
    const areas = ['工作区','模型与智能体','设备与网络','知识与记忆','开发与审查','文档与创作','消息与自动化','系统与安全'];
    const covered = [];
    for (const area of areas) {
      const tab = desk.getByRole('button',{name:new RegExp('^' + area + ' · [0-9]+$')});
      const count = Number((await tab.innerText()).split(' · ').pop());
      assert.ok(count > 0);
      await tab.click();
      await until(async () => await cards.count() === count, 5000, area);
      assert.equal(await tab.getAttribute('aria-pressed'), 'true');
      covered.push(...await shown());
    }
    assert.deepEqual(covered.sort(), combined);
    await desk.getByRole('button', {name:'全部 · 48', exact:true}).click();
    await page.setViewportSize({width:1100,height:820});
    await page.screenshot({path:'/results/management-catalog.png'});
    for (const id of added) {
      const card = desk.locator('[data-crush-card="' + id + '"]');
      await card.getByText('查看与启用', {exact:true}).waitFor();
      await card.locator('[data-open-card]').click();
      const detail = page.locator('[data-crush-detail="' + id + '"]');
      await detail.getByText('插件已停用或尚未授权，先在管理页核对权限。',{exact:true}).waitFor();
      assert.equal(await detail.locator('[data-crush-task]').count(),0);
      await page.keyboard.press('Escape');
      await detail.waitFor({state:'detached'});
    }
    await checkAll();
    await restart();
    await until(async () => (await roster()).length === 48, 30000, 'retained catalog');
    await checkAll();
    assert.ok(!observations().some(o => ['app-server','thread/start','turn/start','thread/resume'].includes(o.key)));
    console.log('CRUSH_QA_OK catalog eight areas, 41 pinned market packages, 148 tool declarations and 40 disabled cards retained after restart');
  } catch (error) {
    await currentPage().screenshot({path:'/results/catalog-failure.png'}).catch(() => {});
    throw error;
  }
};
