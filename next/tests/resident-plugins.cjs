'use strict';
// Explicitly scoped to the offline Linux QA desktop, never a live catalog or profile.
const assert = require('node:assert/strict');
const {createHash} = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const {execFileSync} = require('node:child_process');

module.exports = async function checkResidents({currentPage, workspace, changePlugin, restart,
  processes, desktopPid, wait, until, observations}) {
  assert.equal(__filename, '/qa/resident-plugins.cjs');
  assert.equal(workspace, '/home/test/public-repo');
  assert.equal(process.env.HOME, '/home/test');
  assert.deepEqual(Object.keys(require('node:os').networkInterfaces()).filter(name => name !== 'lo'), []);
  const expected = {
    'crush-artifact': 'resident',
    'crush-auto-pin': null,
    'crush-github': 'on-demand',
    'crush-hooks': 'on-demand',
    'crush-open-in': 'resident',
  };
  const titles = {
    'crush-artifact': /crush · (Offline Artifacts|离线作品台)/,
    'crush-auto-pin': /crush · (Auto Pin|自动置顶)/,
    'crush-github': /crush · (GitHub Workbench|GitHub 工作台)/,
    'crush-hooks': /crush · (Hooks Bus|事件记录)/,
    'crush-open-in': /crush · (Open In|打开项目)/,
  };
  const ids = Object.keys(expected).sort();
  const inputs = JSON.parse(fs.readFileSync('/qa/market/packages.json', 'utf8'));
  // Only these reviewed catalog archives can receive simulated installation consent.
  assert.deepEqual(inputs, {
    'crush-artifact':'78da8d9f6323ebfe1bf748ffa368695188df096bd6b88e1b3f42e5fa4afacdd9',
    'crush-auto-pin':'a4c855a4029ec950aa356d7f71869318e6191fb923f9b1d883e326d4a3be16fb',
    'crush-github':'07d35f9f1dcab2b6ff2640fb80689815a9d515e8137ec644fa5bf106e56af458',
    'crush-hooks':'b64b59725b0935a90a09bf7457cc96941aec401085946400d00f2940fd128928',
    'crush-open-in':'633acfd7da544ffa8b5e06e8ff8717f51adb8eb3aba164c6290947b26633bd56',
  });
  async function bounded(request, label) {
    let timer;
    try {
      return await Promise.race([request, new Promise((_, reject) => {
        timer = setTimeout(() => reject(Error('timeout: ' + label)), 24000);
      })]);
    } finally {
      clearTimeout(timer);
    }
  }
  const status = async () => currentPage().evaluate(async () => {
    const result = await window.electronAPI.crushPlugins('read');
    if (result.unreadable) throw Error('Unexpected unreadable manifest');
    return Object.fromEntries(result.plugins.map(({extension: e, state}) =>
      [e.id, {launch:e.launch, worker:e.worker, state}]));
  });
  const enabled = id => currentPage().evaluate(id => window.electronAPI.ghosts.listSync().ghosts
    .find(g => g.manifest.id === id)?.enabled, id);
  const live = row => row && (row.state === 'loaded' || row.state === 'active');
  await until(async () => Object.keys(await status()).length === 8, 45000, 'bundled roster');
  const original = Object.keys(await status()).sort();
  assert.ok(ids.every(id => !original.includes(id)));
  const artifact = execFileSync('/usr/bin/sha256sum', ['/opt/crush/resources/app.asar'],
    {encoding:'utf8'}).split(' ')[0];
  assert.match(artifact, /^[a-f0-9]{64}$/);
  for (const id of ids) {
    const page = currentPage();
    const file = path.join(workspace, id + '.crush');
    fs.copyFileSync('/qa/market/' + id + '.crush', file, fs.constants.COPYFILE_EXCL);
    const digest = createHash('sha256').update(fs.readFileSync(file)).digest('hex');
    assert.equal(inputs[id], digest);
    const dialogs = page.getByRole('alertdialog');
    await dialogs.waitFor({state:'hidden'});
    const inspection = await bounded(page.evaluate(async p => {
      const data = await window.electronAPI.ghosts.inspect(p);
      return {id:data.manifest.id, version:data.manifest.version, launch:data.manifest.launch, worker:data.manifest.node?.lifecycle ?? null,
        digest:data.packageSha256};
    }, file), 'inspect ' + id);
    const {version, ...detail} = inspection;
    assert.match(version, /^\d+\.\d+\.\d+$/);
    assert.deepEqual(detail, {id, launch:'resident', worker:expected[id], digest});
    const accepted = page.evaluate(async ([file, digest]) => {
      const {ghost} = await window.electronAPI.ghosts.install(file, {enable:true, expectedPackageSha256:digest});
      return ghost.manifest.id;
    }, [file, digest]).catch(e => String(e.message).slice(0,140));
    const dialog = dialogs.filter({hasText:titles[id]}).filter({hasText:version});
    const install = dialog.getByRole('button', {name:/^(安装|Install)$/});
    await Promise.race([
      accepted.then(result => { throw Error('No consent prompt for ' + id + ' ' + result); }),
      install.waitFor({timeout:18000}),
    ]);
    assert.equal(await enabled(id), undefined);
    await install.click({timeout:16000});
    await dialog.waitFor({state:'hidden', timeout:12000});
    assert.equal(await bounded(accepted, 'decision ' + id), id);
    assert.equal(await enabled(id), true);
    console.log('qa-resident installed', id);
  }
  const allLive = async () => {
    const rows = await status();
    return Object.keys(rows).length === 13 && ids.every(id => live(rows[id]));
  };
  const summarize = rows => Object.fromEntries(ids.map(id => [id, rows[id]?.state]));
  await wait(2500);
  console.log('qa-resident initial', JSON.stringify(summarize(await status())));
  await until(allLive, 40000, 'resident plugins running');
  const page = currentPage();
  await page.locator('[data-crush-management-open]:visible').first().click({timeout:15000});
  const center = page.locator('[data-crush-management]');
  await center.getByRole('tab', {name:/^(插件|Plugins)$/}).click({timeout:12000});
  const managed = center.getByTestId('crush-runtime-panel').getByRole('listitem');
  await until(async () => await managed.count() === 13, 12000, 'all installed rows');
  await center.getByRole('button', {name:/^(常驻|Resident)$/}).click();
  await until(async () => await managed.count() === 5, 8000, 'resident filter');
  const displayed = await managed.locator('details dl dd:first-of-type').allTextContents();
  assert.deepEqual(displayed.sort(), ids);
  assert.equal(await managed.getByRole('button', {name:/^(配置|Configure) /}).count(), ids.length);
  await page.screenshot({path:'/results/management-resident.png'});
  await page.keyboard.press('Escape');
  await center.waitFor({state:'detached'});
  assert.ok(await allLive());
  const samples = [];
  const rate = Number(execFileSync('getconf', ['CLK_TCK'], {encoding:'utf8'}).trim());
  assert(rate > 0);
  const start = performance.now();
  const before = new Map(processes(desktopPid()).map(p => [p.key, p.ticks]));
  for (let i = 0; i <= 6; i++) {
    if (i) await wait(Math.max(0, start + 5000*i - performance.now()));
    const rows = await status();
    assert.equal(Object.keys(rows).length, 13);
    for (const id of ids) {
      assert.equal(rows[id].launch, 'resident');
      assert.equal(rows[id].worker, expected[id]);
      assert.ok(live(rows[id]), id + ' ' + rows[id].state);
    }
    const current = processes(desktopPid());
    samples.push({
      seconds: +((performance.now()-start)/1000).toFixed(1),
      processes: current.length,
      rssSumMiB: +(current.reduce((n,p) => n+p.rss,0)/1024).toFixed(1),
      cpuSeconds: +(current.reduce((n,p) => n+p.ticks-(before.get(p.key) ?? 0),0)/rate).toFixed(2),
      states: summarize(rows),
    });
  }
  for (const id of ids) {
    await changePlugin(id, 'disable');
    const rows = await status();
    assert.equal(rows[id].state, 'disabled');
    for (const other of ids.filter(other => other !== id)) assert.ok(live(rows[other]), other);
    await changePlugin(id, 'enable');
    await until(allLive, 20000, 'resume ' + id);
    console.log('qa-resident reactivated', id);
  }
  for (const id of ids) {
    await changePlugin(id, 'uninstall');
    await until(async () => (await enabled(id)) === undefined && !(id in await status()), 15000, 'remove ' + id);
  }
  await restart();
  await until(async () => Object.keys(await status()).length === 8, 45000, 'bundled roster after removal');
  assert.deepEqual(Object.keys(await status()).sort(), original);
  for (const id of ids) assert.equal(await enabled(id), undefined);
  assert.ok(!observations().some(o => ['app-server','thread/start','turn/start','thread/resume'].includes(o.key)));
  fs.writeFileSync('/results/resident.json', JSON.stringify({artifact, inputs, samples, removed:ids}), {flag:'wx'});
  console.log('CRUSH_QA_OK resident confirmed five isolated installations, independent controls and removal after restart');
};
