'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');

module.exports = async function management({page, observations, until, wait}) {
  assert.equal(__filename, '/qa/packaged-management.cjs');
  assert.equal(process.env.HOME, '/home/test');
  page.setDefaultTimeout(12000);
  await page.setViewportSize({width: 1220, height: 820});
  assert.ok(await page.evaluate(() => window.electronAPI.saveDisplayLanguage('zh-CN')));
  await page.reload();
  const button = page.locator('[data-crush-management-open]:visible').first();
  await button.waitFor({timeout: 30000});
  const roster = () => page.evaluate(() => window.electronAPI.ghosts.listSync().ghosts.map(g => ({
    id: g.manifest.id, name: g.manifest.name, enabled: g.enabled, version: g.manifest.version,
  })));
  const plugins = await until(async () => {
    const rows = await roster();
    return rows.length === 8 && rows.every(row => row.enabled) && rows;
  }, 20000, 'eight managed extensions');
  const codex = plugins.find(row => row.id === 'bridge-codex');
  assert.ok(codex);
  const selectable = await page.evaluate(async () => {
    const api = window.electronAPI;
    const keys = api.ghosts.listSync().ghosts.map(g => ({
      id: g.manifest.id,
      key: g.instanceKey || (g.dir.endsWith('/_ns/_root/' + g.manifest.id) ? '_root__' : '') + g.manifest.id,
    })).reverse();
    const clean = await api.crushPlugins('read');
    const selected = await api.crushPlugins('read', keys.map(g => g.key));
    const first = keys[0];
    const repeated = await api.crushPlugins('read', [first.key, first.key]);
    let refused = false;
    try { await api.crushPlugins('read', ['../user']); } catch { refused = true; }
    return {
      refused,
      clean: clean.plugins.every(p => !('slot' in p)) && !/"(?:dir|argv|env|profile|secretBindings|digest|instance|revision|approval|instanceKey)"/.test(JSON.stringify([clean,selected])),
      unique: selected.plugins.length === 8 && new Set(selected.plugins.map(p => p.slot)).size === 8 &&
        selected.plugins.every(p => Number.isInteger(p.slot) && p.extension.id === keys[p.slot]?.id),
      repeated: repeated.plugins.every(p => !('slot' in p)),
    };
  });
  assert.deepEqual(selectable, {refused: true, clean: true, unique: true, repeated: true});
  const countRuns = () => observations().filter(row => [
    'thread/start','thread/resume','turn/start','app-server',
  ].includes(row.key)).length;
  const start = countRuns();
  const text = '管理中心测试草稿，不发送。';
  const editor = page.locator('[contenteditable="true"]:visible, textarea:visible').first();
  await editor.fill(text);
  const panel = page.locator('[data-crush-management]');
  const role = label => panel.getByRole('button', { name: label, exact: true });
  const runtime = panel.getByTestId('crush-runtime-panel');
  const rows = runtime.getByRole('listitem');
  const tab = async (name,section) => {
    await panel.getByRole('tab', {name, exact: true}).click();
    await panel.locator('[data-management-section="' + section + '"]').waitFor();
  };
  const timings = [];
  const open = async () => {
    await button.evaluate(node => {
      node.addEventListener('click', () => performance.mark('qa-center-click'), {capture:true, once:true});
    });
    await button.click();
    await panel.locator('[data-management-section="pending"]').waitFor();
    const elapsed = await panel.evaluate(() => new Promise(resolve => requestAnimationFrame(() =>
      requestAnimationFrame(() => resolve(Math.round(performance.measure('qa-center-visible', 'qa-center-click').duration))))));
    assert.ok(Number.isFinite(elapsed) && elapsed > 0);
    timings.push(elapsed);
    await panel.getByText('本机当前可见的对话中没有待处理请求。', {exact: true}).waitFor();
  };
  const capture = async name => {
    await wait(180);
    assert.equal(await panel.evaluate(root => [root,...root.querySelectorAll('[role=tabpanel], ul, dl')].every(
      node => !node.clientWidth || node.scrollWidth <= node.clientWidth + 1)), true, 'horizontal overflow: ' + name);
    await page.screenshot({path: '/results/management-' + name + '.png'});
  };
  const closeAndCheck = async () => {
    await page.keyboard.press('Escape');
    await panel.waitFor({state:'detached'});
    assert.equal(await editor.evaluate(el => el.value ?? el.textContent), text);
    assert.equal(countRuns(), start);
    assert.deepEqual(await roster(), plugins);
  };
  try {
    await open();
    await capture('inbox');
    await tab('插件','plugins');
    await until(async () => await rows.count() === 8, 12000, 'extension rows');
    assert.equal(await runtime.getByRole('button', {name:/^配置 /}).count(), 8);
    await role('Agent').click();
    await until(async () => await rows.count() === 5, 5000, 'native adapters');
    await role('全部').click();
    await role('常驻').click();
    await runtime.getByText('未找到匹配的插件', {exact: true}).waitFor();
    assert.equal(await rows.count(), 0);
    await role('全部').click();
    const search = panel.getByRole('searchbox');
    await search.fill('BRIDGE-CODEX');
    await until(async () => await rows.count() === 1, 5000, 'search');
    await rows.locator('summary').click();
    await runtime.getByText('原生引擎',{exact:true}).waitFor();
    await capture('plugins');
    await tab('Agent','agents');
    await panel.getByText('本机引擎与账号实例',{exact:true}).waitFor();
    await panel.getByRole('button',{name:/^配置 .*Codex/i}).first().waitFor();
    await capture('agents');
    await tab('用量与配额','usage');
    await panel.getByText('打开已有对话后可以查看用量。',{exact:true}).waitFor();
    await capture('usage');
    await closeAndCheck();
    await page.setViewportSize({width: 920, height: 680});
    await open();
    await panel.getByRole('tab', {selected:true}).press('End');
    await panel.locator('[data-management-section="usage"]').waitFor();
    await closeAndCheck();
    await open();
    await tab('插件','plugins');
    await role('配置 ' + codex.name).click();
    await panel.waitFor({state:'detached'});
    await until(() => page.url().includes('#/plugins'), 6000, 'local plugin settings');
    const toggle = page.getByRole('switch').filter({visible: true}).first();
    await toggle.waitFor();
    assert.ok((await toggle.getAttribute('aria-label'))?.includes(codex.name));
    assert.equal(await toggle.getAttribute('aria-checked'), 'true');
    await page.screenshot({path:'/results/management-config.png'});
    assert.equal(countRuns(), start);
    assert.deepEqual(await roster(), plugins);
    fs.writeFileSync('/results/open-times.json', JSON.stringify(timings), {flag:'wx'});
    await page.evaluate(() => { location.hash = '#/plugins'; });
    await page.reload();
    const desk = page.getByTestId('crush-catalog');
    const active = desk.getByRole('button', {name:'全部 · 8', exact:true});
    await active.waitFor();
    await active.hover();
    await wait(360);
    const ratio = await active.evaluate(target => {
      const context = document.createElement('canvas').getContext('2d', {willReadFrequently:true});
      const fill = color => { context.fillStyle = color; context.fillRect(0,0,1,1); };
      const light = () => {
        const [r,g,b] = [...context.getImageData(0,0,1,1).data].slice(0,3)
          .map(channel => channel/255).map(c => c <= 0.04045 ? c/12.92 : ((c+0.055)/1.055)**2.4);
        return 0.2126*r + 0.7152*g + 0.0722*b + 0.05;
      };
      const nodes = [];
      for (let node = target; node; node=node.parentElement) nodes.unshift(node);
      fill('white');
      for (const node of nodes) fill(getComputedStyle(node).backgroundColor);
      const bg = light();
      fill(getComputedStyle(target).color);
      const fg = light();
      return Math.max(bg,fg)/Math.min(bg,fg);
    });
    console.log('qa-center-contrast', ratio.toFixed(2));
    assert.ok(ratio >= 4.5,'Hovered selection contrast ' + ratio.toFixed(2));
    await desk.getByRole('button',{name:'管理', exact:true}).click();
    const installed = desk.locator('.plugin-installed-name:visible');
    const scroller = desk.locator('xpath=ancestor::main[1]');
    await installed.first().waitFor();
    const seen = new Set(await installed.allTextContents());
    await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await until(async () => {
      for (const name of await installed.allTextContents()) seen.add(name);
      return seen.size === 8;
    }, 8000, 'virtualized installed list before filters');
    assert.deepEqual([...seen].sort(), plugins.map(g => g.name).sort());
    await scroller.evaluate(el => { el.scrollTop = 0; });
    await page.setViewportSize({width:1280, height:1050});
    const assertArea = async (area, ids) => {
      const names = plugins.filter(g => ids.includes(g.id)).map(g => g.name).sort();
      await desk.getByRole('button',{name:area+' · '+ids.length, exact:true}).click();
      await until(async () => await installed.count() === ids.length, 5000, 'installed filter ' + area);
      assert.deepEqual((await installed.allTextContents()).sort(), names);
    };
    await assertArea('模型与智能体', ['bridge-codex','bridge-agy','bridge-gemini','bridge-claude','bridge-deepseek']);
    await assertArea('设备与网络', ['bridge-vessel','crush-net-kit']);
    await assertArea('工作区', ['bridge-history']);
    assert.deepEqual(await roster(), plugins);
    assert.equal(countRuns(), start);
    console.log('CRUSH_QA_OK management passive local status, one-to-one settings, filtering and draft retention');
  } catch (error) {
    await page.screenshot({path:'/results/management-failure.png'}).catch(() => {});
    throw error;
  }
};
