import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';
import { auditA11y } from './ui-guards.mjs';

const calls = (page) => page.evaluate(() => window.__bridgeSmoke.map(([command, ...args]) => [command, ...args]));
const called = async (page, command) => (await calls(page)).filter(([name]) => name === command);
const panel = (page) => page.locator('#home-panel');

/** 隔离的桌面夹具。服务端留了收据，但本机还没成功启动。 */
export async function auditRecovery(page) {
  await page.locator('#home-voyage-toggle').waitFor({state:'attached'});
  if (await page.locator('#home-voyage').isVisible()) {
    await page.locator('.vb-top').getByRole('button',{name:'今天',exact:true}).click();
  }
  await page.evaluate(() => {
    const api = window.__TAURI_INTERNALS__;
    const invoke = api.invoke.bind(api);
    const test = window.recoveryCase = { creates:0, starts:0, returned:false, switched:false, leaked:false, tidy:0 };
    const el = document.getElementById('home-gate-list');
    new MutationObserver(() => {
      if (el.textContent.includes('previous-owner')) test.leaked = true;
    }).observe(el, {childList:true,subtree:true});
    api.invoke = async (command, args) => {
      if (command === 'cards_view') return [];
      if (command === 'card_create') { test.creates++; throw Error('模拟出卡后连接中断'); }
      if (command === 'card_start') test.starts++;
      if (command === 'card_give_lookup' && test.creates) {
        return {work_id:'wk-20261214-0830-1234',project_id:'alpha',to_member:'desk',status:test.returned?'returned':'accepted'};
      }
      if (command === 'vessel_snapshot' && test.switched) {
        const sources = ['previous-owner','still-authorized'].map(project =>
          ({project,available:false,complete:false,checked_at:null,reason:'暂不可用'}));
        return {scope:'new-scope',configured:true,connected:!test.expired,auth_expired:!!test.expired,
          member:'other',help:[],sources,projects:['still-authorized'],revoked_projects:['previous-owner'],
          given:[],cleanup:[],alerts:[],asks:[]};
      }
      if (command === 'card_tidy_view' && test.switched) {
        return {ready: ++test.tidy===1 ? [{work_id:'old',goal:'previous-owner',worktree:'previous'}] : [],kept:[],checked_at:1};
      }
      return invoke(command,args);
    };
    window.__bridgeEmit('desktop-dirty',1);
  });
  const form = page.locator('#home-compose');
  await page.locator('#home-goal').fill('核对个人卡');
  await form.locator('#home-create').click();
  const resume = form.getByRole('button',{name:'继续原卡'});
  await resume.waitFor();
  await form.locator('#home-create').click();
  await page.waitForFunction(() => !document.getElementById('home-create').disabled);
  await resume.waitFor();
  assert.equal(await page.locator('#home-goal').inputValue(),'核对个人卡');
  assert.deepEqual(await page.evaluate(()=>[window.recoveryCase.creates,window.recoveryCase.starts]),[1,0]);
  await page.evaluate(()=>{window.recoveryCase.returned=true;});
  await form.getByRole('button',{name:'核对原卡'}).click();
  await page.waitForFunction(()=>!Object.keys(localStorage).some(k=>k.startsWith('bridge:card:')));
  await page.evaluate(()=>{window.recoveryCase.switched=true;window.__bridgeEmit('desktop-dirty',2);});
  await page.waitForFunction(()=>window.recoveryCase.tidy>=2);
  await page.waitForFunction(()=>document.body.innerText.includes('still-authorized'));
  assert.equal(await page.evaluate(()=>document.body.innerText.includes('previous-owner')),false);
  await page.evaluate(()=>{window.recoveryCase.expired=true;window.__bridgeEmit('desktop-dirty',3);});
  await page.waitForFunction(()=>window.recoveryCase.tidy>=3 && !document.body.innerText.includes('still-authorized'));
  assert.equal(await page.evaluate(()=>window.recoveryCase.leaked),false);
}

/** 设置都在新首页里改：没切去旧版工作台，也没弹旧版的深色设置窗。 */
async function stayHome(page) {
  assert.equal(await page.locator('#app').getAttribute('data-view'), 'home', 'stays on the new home page');
  assert.equal(await page.locator('dialog[open]').count(), 0, 'no legacy dialog');
}

/** 抽屉打开了：标题对，光标进了抽屉。 */
async function opened(page, title) {
  await panel(page).waitFor();
  assert.equal(await page.locator('#home-panel-title').textContent(), title);
  assert(await page.evaluate(() => document.getElementById('home-panel').contains(document.activeElement)), 'focus moves into the drawer');
  await stayHome(page);
}

/** 抽屉收起了：光标回到点开它的那个按钮上。 */
async function closedTo(page, key) {
  await panel(page).waitFor({ state: 'hidden' });
  await page.waitForFunction((want) => document.activeElement?.dataset.key === want, key);
  await stayHome(page);
}

/** 抽屉开着时：不横向滚动，控件都有名字，字的对比度够。 */
async function drawerAudit(page) {
  const overflow = await page.evaluate(() => {
    const box = document.getElementById('home-panel');
    return { page: document.documentElement.scrollWidth - window.innerWidth, drawer: box.scrollWidth - box.clientWidth };
  });
  assert(overflow.page <= 0 && overflow.drawer <= 0, 'no sideways scroll ' + JSON.stringify(overflow));
  const a11y = await auditA11y(page);
  const contrast = await page.evaluate(documentContrast);
  assert(contrast.minimum >= 4.5, JSON.stringify(contrast.failures));
  assert.deepEqual(contrast.failures.filter((failure) => !failure.reason), []);
  return { a11y: a11y.violations, contrast: contrast.minimum };
}

// 设置抽屉：清理请求、清理目录、设备健康、连接舰艇，都在首页右侧的抽屉里办。
async function auditPanels(page, gates) {
  const audits = {};

  // 清理请求：抽屉里核对清单；收起、「不清」都撤掉核对单；「清理」就是确认，带上门卫的二次确认。
  await page.locator('.home-nav[data-page=today]').click();
  const sweepGate = gates.filter({ hasText: '舰艇请你清理 1 个文件' });
  const look = sweepGate.getByRole('button', { name: /^看清单/ });
  await look.click();
  await opened(page, '舰艇请你清理 1 个文件');
  await page.locator('#home-sweep-files', { hasText: '/fixture/public/duplicate.bin' }).waitFor();
  assert.match(await page.locator('#home-sweep-notice').textContent(), /批量清理命中多步门卫预警/);
  assert.equal(await page.locator('#home-sweep-hashes').textContent(), '/fixture/public/duplicate.bin\nBLAKE2b ' + 'a'.repeat(128));
  audits.sweep = await drawerAudit(page);
  await page.keyboard.press('Escape');
  await closedTo(page, 'clean:fixture-cleanup:main');
  await page.waitForFunction(() => window.__bridgeSmoke.some(([name]) => name === 'clean_cancel'));
  await look.click();
  await page.locator('#home-sweep-yes:enabled').waitFor();
  await page.locator('#home-sweep-no').click();
  await closedTo(page, 'clean:fixture-cleanup:main');
  await page.locator('#home-toast-text', { hasText: '没清理' }).waitFor();
  await page.waitForFunction(() => window.__bridgeSmoke.filter(([name]) => name === 'clean_cancel').length === 2);
  assert.deepEqual(await called(page, 'clean_execute'), []);
  await look.click();
  await page.locator('#home-sweep-yes:enabled').click();
  await panel(page).waitFor({ state: 'hidden' });
  await sweepGate.waitFor({ state: 'detached' });
  await page.locator('#home-toast-text', { hasText: '搬进待删除区了' }).waitFor();
  assert.deepEqual(await called(page, 'clean_cancel'), [['clean_cancel', 'fixture-ticket'], ['clean_cancel', 'fixture-ticket']]);
  assert.deepEqual(await called(page, 'clean_execute'), [['clean_execute', 'fixture-ticket', true]]);
  await stayHome(page);

  // 清理目录：开关和目录在抽屉里改；先在本机查一遍，「保存」就是确认；「撤回授权」只在开着时有。
  await page.locator('.home-nav[data-page=local]').click();
  const cleanLine = page.locator('#home-local-groups .home-line', { hasText: '清理目录' });
  await cleanLine.getByRole('button', { name: '改' }).click();
  await opened(page, '清理目录');
  const roots = page.locator('#home-clean-roots');
  await page.locator('#home-clean-roots:enabled').waitFor();
  assert.equal(await roots.inputValue(), '/fixture/public');
  assert.equal(await page.getByRole('switch', { name: '允许接收清理金卡' }).isChecked(), true);
  await roots.fill('/fixture/public\nrelative/dir');
  await page.locator('#home-clean-save').click();
  await page.locator('#home-clean-error', { hasText: '「relative/dir」不是绝对路径' }).waitFor();
  assert.equal(await roots.getAttribute('aria-invalid'), 'true');
  assert.deepEqual(await called(page, 'clean_configure'), []);
  await roots.fill('/fixture/public\n/fixture/archives\n/fixture/public');
  audits.clean = await drawerAudit(page);
  await page.locator('#home-clean-save').click();
  await closedTo(page, 'local:清理目录');
  assert.deepEqual(await called(page, 'clean_configure'), [['clean_configure', { enabled: true, roots: ['/fixture/public', '/fixture/archives'] }]]);
  await cleanLine.getByText('允许清理 2 个目录').waitFor();
  await cleanLine.getByRole('button', { name: '改' }).click();
  await page.locator('#home-clean-roots:enabled').waitFor();
  assert.equal(await roots.inputValue(), '/fixture/public\n/fixture/archives');
  await page.locator('#home-clean-revoke').click();
  await closedTo(page, 'local:清理目录');
  assert.deepEqual((await called(page, 'clean_configure')).at(-1), ['clean_configure', { enabled: false, roots: ['/fixture/public', '/fixture/archives'] }]);
  await cleanLine.getByText('没给').waitFor();

  // 设备健康：只读；报给舰艇的原样一项一项列出来，本机的几个数另外一行，不改开关。
  const healthLine = page.locator('#home-local-groups .home-line', { hasText: '设备健康' });
  await healthLine.getByRole('button', { name: '看报了什么' }).click();
  await opened(page, '设备健康上报');
  await page.locator('#home-health-rows li').first().waitFor();
  assert.deepEqual(JSON.parse(await page.locator('#home-health-json').textContent()),
    { status: 'online', disks: [{ used_pct: null, used: null, total: null, free: null }] });
  assert.equal(await page.locator('#home-health-local').textContent(), 'CPU 4 核 · 内存 — · 负载 3.2');
  assert.match(await page.locator('#home-panel-state').textContent(), /关着/);
  audits.health = await drawerAudit(page);
  await page.locator('#home-panel-close').click();
  await closedTo(page, 'local:设备健康:more');
  assert.equal((await called(page, 'vessel_health_set')).length, 2, 'looking does not toggle reporting');

  // 连接舰艇：粘贴入舰配置回填；令牌只查格式；错在哪一栏就标在哪一栏；断开要点两下。
  const change = page.locator('[data-key="local:连接"]');
  assert.equal(await change.textContent(), '改连接');
  await change.click();
  await opened(page, '连接舰艇');
  assert.equal(await page.locator('#home-vessel-unlink').isVisible(), true);
  const paste = page.locator('#home-join-json');
  await paste.fill('{"token":"fixture"}');
  await page.locator('#home-join-apply').click();
  await page.locator('#home-join-status', { hasText: '请移除令牌' }).waitFor();
  assert.equal(await paste.getAttribute('aria-invalid'), 'true');
  await paste.fill(JSON.stringify({ schema: 'bridge-vessel-join-v1', vessel_url: 'https://vessel.example.test',
    projects: [{ project_id: 'alpha', repo: 'owner/alpha' }, { project_id: 'beta', repo: 'owner/beta' }] }));
  await page.locator('#home-join-apply').click();
  await page.locator('#home-join-status', { hasText: '已回填 2 个项目' }).waitFor();
  const token = page.locator('#home-vessel-token');
  assert(await token.evaluate((item) => item === document.activeElement), 'after importing, the cursor waits in the token field');
  assert.equal(await page.locator('#home-vessel-origin').inputValue(), 'https://vessel.example.test');
  const project = (n) => page.getByRole('group', { name: `项目 ${n}` });
  assert.equal(await project(1).getByLabel('项目 ID').inputValue(), 'alpha');
  assert.equal(await project(2).getByLabel('仓库').inputValue(), 'owner/beta');
  assert.equal(await project(2).getByLabel('本机目录（可选）').inputValue(), '/fixture/beta', 'matched to a discovered repo');
  await page.locator('#home-vessel-connect').click();
  await page.locator('#home-vessel-error', { hasText: '设备令牌' }).waitFor();
  assert.equal(await token.getAttribute('aria-invalid'), 'true');
  assert(await token.evaluate((item) => item === document.activeElement));
  await token.fill('bvl_' + 'A'.repeat(43));
  await page.locator('#home-vessel-advanced summary').click();
  const member = page.locator('#home-vessel-member');
  await member.fill('bm_short');
  await page.locator('#home-vessel-advanced summary').click();
  await page.locator('#home-vessel-connect').click();
  await page.locator('#home-vessel-error', { hasText: '成员令牌' }).waitFor();
  assert.equal(await page.locator('#home-vessel-advanced').evaluate((item) => item.open), true, 'an advanced mistake opens the advanced part');
  assert(await member.evaluate((item) => item === document.activeElement));
  assert.deepEqual(await called(page, 'vessel_connect'), []);
  await member.fill('');
  audits.vessel = await drawerAudit(page);
  await page.locator('#home-vessel-connect').click();
  await closedTo(page, 'local:连接');
  assert.deepEqual(await called(page, 'vessel_connect'), [['vessel_connect', {
    endpoint: 'https://vessel.example.test', intel_endpoint: null, clean_signing_key: null, local_llm_url: null, local_llm_model: null,
    projects: [{ project_id: 'alpha', repo: 'owner/alpha', path: '/fixture/alpha' }, { project_id: 'beta', repo: 'owner/beta', path: '/fixture/beta' }],
    token: true, member_token: null,
  }]]);
  assert.equal(await token.inputValue(), '', 'the token leaves the form when the drawer closes');
  await page.locator('#home-local-groups .home-line', { hasText: '已连上 · vessel.example.test' }).waitFor();
  await change.click();
  await opened(page, '连接舰艇');
  assert.equal(await page.locator('#home-panel-state').textContent(), '已连上 · vessel.example.test');
  const unlink = page.locator('#home-vessel-unlink');
  await unlink.click();
  assert.equal(await unlink.textContent(), '再点一下：断开');
  assert.deepEqual(await called(page, 'vessel_disconnect'), []);
  await unlink.click();
  await closedTo(page, 'local:连接');
  assert.deepEqual(await called(page, 'vessel_disconnect'), [['vessel_disconnect']]);
  // 侧栏的连接状态在手机宽度下收起了：只看字。
  await page.waitForFunction(() => document.getElementById('home-vessel-label').textContent === '舰艇 · 没连上');
  assert.equal(await change.textContent(), '连接舰艇');

  // 今天页：没连上时，出卡框下面那句里的「连接舰艇」也打开同一个抽屉；没连上就没有「断开」。
  await page.locator('.home-nav[data-page=today]').click();
  await page.locator('#home-compose-hint').getByRole('button', { name: '连接舰艇' }).click();
  await opened(page, '连接舰艇');
  assert.equal(await page.locator('#home-vessel-unlink').isHidden(), true);
  assert.equal(await page.locator('#home-panel-state').textContent(), '没连上');
  await page.keyboard.press('Escape');
  await closedTo(page, 'hint:vessel');
  return audits;
}

// 首页：今天、抽屉、交回可撤销、全部按推荐、出卡、本机页一键配好 Orca。
export async function auditHome(page, { timed = false } = {}) {
  const voyage = page.locator('#home-voyage');
  await voyage.waitFor({state:'attached'});
  if (!await voyage.isVisible()) await page.locator('#home-voyage-toggle').click();
  await voyage.locator('.vb-line').first().waitFor();
  const reads = await called(page,'card_seen');
  const search = voyage.getByRole('searchbox');
  await search.fill('aa03');
  assert.equal(await voyage.locator('.vb-line').count(),1);
  assert.match(await voyage.locator('.vb-info').textContent(), /alpha.*wk-20261204-0800-aa03/);
  assert.equal(await voyage.locator('.vb-facts button').count(),0,'代派卡无本机验收');
  await search.fill('a1f3');
  assert.match(await voyage.locator('.vb-info').textContent(), /alpha.*wk-20261204-0900-a1f3/);
  assert.equal(await voyage.getByRole('button',{name:'核对',exact:true}).count(),1);
  if (await voyage.locator('.vb-person button').count()) {
    await voyage.getByRole('button',{name:'换同伴'}).click();
    const dress = page.getByRole('dialog',{name:'选择同伴'});
    await dress.locator('[data-person="nan"]').click();
    await dress.getByRole('button',{name:'水滴'}).click();
    await dress.getByRole('tab',{name:'小伙伴'}).click();
    assert.equal(await dress.locator('[data-pet]').count(),6);
    await dress.locator('[data-pet="samoyed"]').click();
    await dress.getByRole('button',{name:'打个盹'}).click();
    await dress.locator('.vb-pet[title="雪团"]').waitFor({state:'visible'});
    await dress.getByRole('button',{name:'不显示'}).click();
    assert.equal(await dress.locator('.vb-pet').isVisible(),false);
    await page.keyboard.press('Escape');
    await dress.waitFor({state:'hidden'});
    assert.equal(await voyage.locator('.vb-person h2').textContent(),'林澈');
    // 关闭事件排队时立即重开，旧事件不能清掉新的试穿。
    await page.evaluate(()=>{
      const choose=document.querySelector('.vb-person button');
      choose.click(); document.querySelector('.vb-dress').close(); choose.click();
    });
    await dress.locator('[data-person="su"]').click();
    await dress.getByRole('button',{name:'选用',exact:true}).click();
    assert.equal(await voyage.locator('.vb-person h2').textContent(),'苏禾');
    await voyage.getByRole('button',{name:'换同伴'}).click();
    await dress.locator('[data-person="lin"]').click();
    await dress.getByRole('button',{name:'选用',exact:true}).click();
    assert.equal(await voyage.locator('.vb-person h2').textContent(),'林澈');
  }
  assert.deepEqual(await called(page,'card_seen'),reads,'预览不会写已读');
  await search.fill('');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await voyage.getByRole('button',{name:'今天',exact:true}).click();
  const gates = page.locator('#home-gate-list .home-gate');
  await gates.first().waitFor();
  assert.match(await page.locator('#home-headline').textContent(), /件事等你拍板/);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), 'no sideways scroll');
  const a11y = await auditA11y(page);
  const contrast = await page.evaluate(documentContrast);
  // 金卡是渐变底，量不了；量得了的都要够 4.5。
  assert(contrast.count > 30 && contrast.minimum >= 4.5, JSON.stringify(contrast.failures));
  assert.deepEqual(contrast.failures.filter((failure) => !failure.reason), []);

  if (timed) {
    const before = await page.evaluate(() => {
      window.queueRows = [...document.querySelectorAll('#home-gate-list .home-gate, #home-rows li, .home-task-queue li')];
      for (let i = 0; i < 10; i++) window.__bridgeEmit('desktop-dirty', i);
      return window.__bridgeCounts.cards_view;
    });
    await page.waitForFunction(n => window.__bridgeCounts.cards_view > n, before);
    const refresh = await page.evaluate(async () => {
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      return [window.__bridgeCounts.cards_view, window.queueRows.filter(item => !item.isConnected).length];
    });
    assert.deepEqual(refresh, [before + 1, 0], '重复事件合并，不换掉静止的行');
    assert.deepEqual(await called(page, 'vessel_task_lookup'), []);
    assert.deepEqual(await called(page, 'vessel_project_readiness'), []);
  }
  assert.equal(await gates.first().getAttribute('data-kind'),'alert');
  const first = gates.filter({hasText:'改登录页的报错文案'}).first();
  const title = await first.locator('h3').textContent();
  const look = first.getByRole('button', { name: '看一眼' });
  await look.click();
  const drawer = page.locator('#home-drawer');
  await drawer.waitFor();
  assert.equal(await page.locator('#home-drawer-title').textContent(), title);
  assert.match(await page.locator('#home-sheet-bounds').textContent(), /Orca 默认跳过确认/);
  assert.match(await page.locator('#home-sheet-bounds').textContent(), /进不了主线/);
  if (timed) {
    assert.equal((await called(page, 'vessel_open_web')).filter(row => row[2] === 'card').length, 0);
    await drawer.getByRole('button', { name: /^网页看卡/ }).click();
    assert.deepEqual((await called(page, 'vessel_open_web')).at(-1),
      ['vessel_open_web', 'alpha', 'card', 'wk-20261204-0900-a1f3', 'fixture-desk']);
    await drawer.getByText('核对差异与验收证据').click();
    const files = drawer.getByLabel('查看文件差异');
    await files.selectOption({index:1});
    await drawer.locator('button.home-diff-row').click();
    await drawer.locator('.home-inspection textarea').fill('只在本机的批注');
    await drawer.getByText('定位原行').click();
    const reads = await called(page, 'card_inspect');
    assert.deepEqual(reads.map(row => row[3]), [{range:'handback',file:null},
      {range:'handback',file:{index:0,version:'4'.repeat(64)}}]);
    await drawer.getByText('核对差异与验收证据').click();
    await drawer.getByText('交付物与复测材料').click();
    await drawer.getByText(/仅可查看存在状态/).waitFor();
    await drawer.getByRole('button', {name:'核对并查看 · tests.json'}).click();
    await drawer.getByText(/测试 12 项 · 失败 0 · 跳过 1/).waitFor();
    assert.deepEqual((await called(page,'card_artifacts')).map(row => row[3]),
      [{file:null},{file:{index:1,version:'7'.repeat(64)}}]);
    await drawer.getByText('交付物与复测材料').click();
    await drawer.getByText('同级子任务与交回结果').click();
    const target = drawer.getByLabel('子任务目标');
    await target.fill('加回归覆盖');
    await drawer.getByLabel('接卡成员 · Codex').selectOption('bob');
    await drawer.getByLabel(/允许改动的相对路径/).fill('tests');
    await target.dispatchEvent('compositionstart');
    await target.press('Enter');
    assert.equal((await called(page,'card_children')).length,1);
    await target.dispatchEvent('compositionend');
    await page.evaluate(() => new Promise(done => setTimeout(done,0)));
    await drawer.getByRole('button',{name:'派出同级子任务'}).evaluate(b => { b.click(); b.click(); });
    await drawer.getByText(/仍需 1 项交回/).waitFor();
    await drawer.getByText(/bob · 等待接单/).waitFor();
    assert.deepEqual((await called(page,'card_children')).map(row => row[1]),['status','create','status']);
    await drawer.getByText('同级子任务与交回结果').click();
    const discussion = drawer.getByText('原卡讨论与追问');
    await discussion.click();
    await drawer.getByText(/这张卡的共享记录 · wk-/).waitFor();
    const readsHere = await called(page,'card_discussion');
    assert.equal(readsHere.length,1);
    assert.equal(readsHere[0][4],reads[0][2]);
    await discussion.click();
  }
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
    await page.locator('#home-toast-text', { hasText: '等待舰艇回执' }).waitFor();
    const [, , pin, autoMerge] = (await called(page, 'card_hand_back'))[0];
    assert.equal(pin.base_sha, '1'.repeat(40));
    assert.equal(pin.head_sha, 'd'.repeat(40));
    assert.equal(pin.output_sha256, 'e'.repeat(64));
    assert.equal(autoMerge, false);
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
  const answers = (await called(page, 'card_answer')).length;
  await input.evaluate(input => {
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles:true }));
    input.form.requestSubmit();
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles:true }));
    input.form.requestSubmit();
  });
  assert.equal((await called(page, 'card_answer')).length, answers);
  // 与出卡输入框相同，先让选词那次回车结束，再单独按一次确认。
  await page.evaluate(() => new Promise(done => setTimeout(done,0)));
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

  // 第 4 步：请你审查、可以合并、审查卡；「出给别人」一栏。
  const askReview = gates.filter({ hasText: '给设置页加深色模式' });
  assert.equal(await askReview.locator('.home-gate-tag').textContent(), '等你审查');
  // 已经在本机审着的那张不再出「请你审查」，出它自己的金卡：报告写好了，推荐「通过」。
  assert.equal(await gates.filter({ hasText: '给表格加排序' }).count(), 1);
  const drafted = gates.filter({ hasText: '审查「给表格加排序」' });
  await drafted.getByRole('button', { name: '看报告' }).click();
  await drawer.waitFor();
  assert.match(await page.locator('#home-review-text').textContent(), /结论：通过/);
  assert.equal(await page.locator('#home-review-meta').textContent(), '它建议：通过 · 50 分钟前');
  assert.equal(await page.locator('#home-check-box').isHidden(), true);
  assert.deepEqual(await page.locator('#home-drawer-acts button').allTextContents(), ['通过', '要改', '在 Orca 里打开', '网页看卡', '复制交接包']);
  // 从抽屉入口验证「复制交接包」：成功写入剪贴板与剪贴板不可用降级提示两条路径。
  await page.evaluate(() => {
    window.__copiedHandover = [];
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: async (text) => {
          window.__copiedHandover.push(text);
        },
      },
    });
  });
  await page.locator('#home-drawer-acts').getByRole('button', { name: '复制交接包', exact: true }).click();
  await page.locator('#home-toast-text', { hasText: '已复制交接包（已脱敏，截断中间 2 条）' }).waitFor();
  assert.equal(await page.evaluate(() => window.__copiedHandover.length), 1);
  assert.deepEqual(await called(page, 'card_hot_handover'), [['card_hot_handover', 'wk-20261204-0800-aa05']]);
  await page.evaluate(() => {
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: async () => {
          throw new Error('clipboard denied');
        },
      },
    });
  });
  await page.locator('#home-drawer-acts').getByRole('button', { name: '复制交接包', exact: true }).click();
  await page.locator('#home-toast-text', { hasText: '剪贴板不可用' }).waitFor();
  // 点「要改」时可以补一句改哪里（第 4 步真机）：放在报告最前面。这里先撤销，真交在量时延的那个窗口大小上。
  const remark = page.locator('#home-review-note');
  assert.equal(await remark.isVisible(), true);
  await remark.fill('空字符串的情况单独写一条测试');
  await page.locator('#home-drawer-acts').getByRole('button', { name: '要改', exact: true }).click();
  await page.locator('#home-toast-text', { hasText: '5 秒后交审查：要改（带上你补的一句）' }).waitFor();
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销，没有交审查' }).waitFor();
  await page.keyboard.press('Escape');
  await drawer.waitFor({ state: 'hidden' });
  await drafted.getByRole('button', { name: /^通过/ }).click();
  await undo.waitFor();
  assert.match(await page.locator('#home-toast-text').textContent(), /5 秒后交审查：通过/);
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销，没有交审查' }).waitFor();
  assert.deepEqual(await called(page, 'card_review_submit'), []);
  // 可以合并：5 秒内可撤销。
  const mergeGate = gates.filter({ hasText: '修导出文件名的转义' });
  assert.equal(await mergeGate.locator('.home-gate-tag').textContent(), '等你合并');
  await mergeGate.getByRole('button', { name: /^合并/ }).click();
  await page.locator('#approval[open]').waitFor();
  assert.match(await page.locator('#approval-scope').innerText(), /f{40}/);
  await page.locator('#approve-button').click();
  await undo.waitFor();
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销，没有合并' }).waitFor();
  assert.deepEqual(await called(page, 'card_merge'), []);
  // 请你审查：在 Orca 里起你的智能体审一遍，这一件就不在「等你拍板」里了。
  await askReview.getByRole('button', { name: /^让智能体审一遍/ }).click();
  await page.locator('#home-toast-text', { hasText: '审一遍了' }).waitFor();
  assert.deepEqual(await called(page, 'card_review_start'), [['card_review_start', 'alpha', 'wk-20261204-0800-aa01']]);
  await askReview.waitFor({ state: 'detached' });
  // 出给别人：走到哪了、最新一句进展；在本机审着的写「你在审」。
  await page.locator('#home-tab-given').click();
  await page.locator('#home-rows .home-row').nth(4).waitFor();
  assert.deepEqual(await page.locator('#home-rows .home-row-state').allTextContents(), ['你在审', '可以合并', '在做', '等对方接', '你在审']);
  assert.equal(await page.locator('#home-rows .home-row-sub').nth(2).textContent(), 'alpha · 给 carol · 进展：目录写好了 · 3 分钟前');
  assert.equal(await page.locator('#home-rows .home-row').nth(1).getByRole('button', { name: '合并', exact: true }).count(), 1);
  if (timed) {
    await page.locator('#home-rows .home-row').nth(1).getByRole('button', {name:'合并',exact:true}).click();
    await page.locator('#approval[open]').waitFor();
    await page.locator('#approve-button').click();
    await page.waitForFunction(() => window.__bridgeSmoke.some(([name]) => name === 'card_merge'),null,{timeout:9000});
    const [merge] = await called(page,'card_merge');
    assert.deepEqual(merge.slice(0,4),['card_merge','alpha','wk-20261204-0800-aa02','f'.repeat(40)]);
  }
  const seen = await called(page, 'card_seen');
  await page.locator('#home-rows .home-row').nth(2).getByRole('button', { name: /^网页看卡/ }).click();
  assert.deepEqual((await called(page, 'vessel_open_web')).at(-1),
    ['vessel_open_web', 'alpha', 'card', 'wk-20261204-0800-aa03', 'fixture-desk']);
  assert.deepEqual(await called(page, 'card_seen'), seen);
  const dialog = page.getByRole('dialog',{ name:'原卡讨论' });
  await page.locator('#home-rows .home-row').nth(2).getByRole('button',{name:/原卡讨论/}).click();
  await dialog.getByText('这张卡的共享记录 · wk-20261204-0800-aa03').waitFor();
  assert.deepEqual((await called(page,'card_discussion')).at(-1),
    ['card_discussion','read','fixture-desk','alpha','wk-20261204-0800-aa03']);
  await page.keyboard.press('Escape');
  await dialog.waitFor({state:'hidden'});
  await page.locator('#home-tab-given').press('ArrowRight');
  assert.equal(await page.locator('#home-tab-doing').getAttribute('aria-selected'), 'true');

  // 第 5 步：清理用完的工作树（5 秒内可撤销），风向在「今天」页底下，点开在浏览器里看。
  const tidyGate = gates.filter({ hasText: '清理 2 棵用完的工作树' });
  assert.equal(await tidyGate.locator('.home-gate-tag').textContent(), '清理建议');
  assert.equal(await tidyGate.locator('.home-gate-line').textContent(), '「修复导出文件名乱码」「改按钮颜色」：卡都合并了、审查都交了');
  await tidyGate.getByRole('button', { name: /^清理/ }).click();
  await page.locator('#approval[open]').waitFor();
  const scope = await page.locator('#approval-scope').innerText();
  assert.match(scope,/a{40}/);
  assert.match(scope,/b{40}/);
  assert.match(scope,/保留.*bridge-wk-20261203-1500-d0d0/);
  await page.locator('#approve-button').click();
  await undo.waitFor();
  assert.match(await page.locator('#home-toast-text').textContent(), /5 秒后清理 2 棵工作树/);
  await undo.click();
  await page.locator('#home-toast-text', { hasText: '已撤销，没有清理' }).waitFor();
  assert.deepEqual(await called(page, 'card_tidy'), []);
  const radar = page.locator('#home-radar .home-row');
  await radar.nth(1).waitFor();
  assert.equal(await radar.count(), 2);
  assert.match(await radar.first().locator('.home-row-sub').textContent(), /^支持在多个工作树之间切换。 · feed · \d+月\d+日$/);
  await radar.first().locator('.home-row-open').click();
  assert.deepEqual(await called(page, 'vessel_open_link'), [['vessel_open_link', 'https://news.example/a']]);

  // 额度：停在额度上的卡写「等额度恢复」，不进「等你拍板」；Codex 用完时出卡按钮灰着，说几点恢复，不替你排队。
  const spent = page.locator('#home-rows .home-row', { hasText: '给导出加 CSV 格式' });
  assert.equal(await spent.locator('.home-row-state').textContent(), '等额度恢复');
  assert.equal(await gates.filter({ hasText: '给导出加 CSV 格式' }).count(), 0);
  assert.match(await page.locator('#home-compose-hint').textContent(), /^Codex 额度用完，(明天 )?[0-9]{2}:[0-9]{2} 恢复；到时候再出卡，舰桥不替你排队。$/);
  assert.equal(await page.locator('#home-create').isDisabled(), true);
  assert.equal(await page.locator('#home-goal').isDisabled(), false, 'the goal can be written down while waiting');
  // 出给别人（@成员）不用你的额度：写上就能点。
  await page.locator('#home-goal').fill('@bob 给导出加一个进度条');
  await page.locator('#home-create:enabled').waitFor();
  assert.equal(await page.locator('#home-compose-hint').isHidden(), true);
  await page.locator('#home-goal').fill('');
  await page.locator('#home-create:disabled').waitFor();
  await page.locator('.home-nav[data-page=local]').click();
  await page.locator('#home-local-groups .home-line', { hasText: '额度' })
    .getByText(/^Codex 用完，(明天 )?[0-9]{2}:[0-9]{2} 恢复；1 张卡到点自动接着做$/).waitFor();
  await page.locator('.home-nav[data-page=today]').click();
  // 到点舰桥让它接着做了：出卡按钮回来。
  await page.evaluate(() => {
    window.__bridgeTouch('wk-20261204-0915-d9e1', { phase: 'working', note: null });
    window.__bridgeEmit('desktop-dirty', 1);
  });
  await page.locator('#home-create:enabled').waitFor();
  assert.equal(await page.locator('#home-compose-hint').isHidden(), true);
  assert.equal(await spent.locator('.home-row-state').textContent(), '在做');

  if (timed) {
    await page.evaluate(() => { window.__bridgeOffer(); window.__bridgeEmit('desktop-dirty', 1); });
    const one = gates.filter({ hasText:'验证接单与开工' });
    await one.getByRole('button',{ name:/^接单/ }).click();
    await one.getByRole('button',{ name:/^在本机开工/ }).waitFor();
    assert.equal((await called(page, 'card_accept')).length, 1);
    assert.equal((await called(page, 'card_start')).length, 0);
    await one.getByRole('button',{ name:/^在本机开工/ }).click();
    await one.waitFor({state:'detached'});
    assert.equal((await called(page, 'card_start')).length, 1);
    const local = page.locator('#home-rows .home-row').filter({ hasText:'验证接单与开工' });
    await local.locator('.home-row-open').click();
    await page.getByRole('button', {name:'换机继续'}).click();
    const transfer = page.getByRole('dialog', {name:'换机继续'});
    await transfer.getByRole('button',{name:'拉取并申请接手'}).click();
    await transfer.getByText(/等待原机停写/).waitFor();
    assert.equal(await transfer.getByText('接手并启动新一轮').count(),0);
    await page.evaluate(() => window.__bridgeReleased());
    await transfer.getByRole('button',{name:'核对执行权'}).click();
    await transfer.getByRole('button',{name:'接手并启动新一轮'}).click();
    await transfer.getByText(/第 2 轮/).waitFor();
    assert.deepEqual((await called(page,'card_execution')).map(row => row[1]),
      ['status','prepare','status','status','claim','status']);
    await transfer.getByRole('button',{name:'关闭'}).click();
    await page.keyboard.press('Escape');
  }

  if (timed) {
    assert.equal((await called(page,'vessel_template_catalog')).length,0);
    await page.locator('#home-goal').fill('菜单焦点错位');
    await page.locator('#home-compose').getByRole('button',{name:'项目模板'}).click();
    await page.getByLabel('模板类型').selectOption({index:1});
    await page.getByLabel('模板验收方式').selectOption({index:1});
    await page.getByLabel('引用项目 Skill').selectOption({index:1});
    await page.getByRole('button',{name:'填入草稿'}).click();
    await page.getByRole('button',{name:'撤下模板'}).waitFor();
    assert.match(await page.locator('#home-goal').inputValue(),/先复现问题/);
    assert.equal((await called(page,'card_create')).length,0);
    assert.equal((await called(page,'vessel_template_catalog')).length,2);
    await page.getByRole('button',{name:'撤下模板'}).click();
    assert.equal(await page.locator('#home-goal').inputValue(),'菜单焦点错位');
  }
  await page.locator('#home-goal').fill('🚄'.repeat(161));
  assert.equal(await page.locator('#home-create').isDisabled(), true);
  await page.locator('#home-goal').press('Enter');
  assert.equal((await called(page, 'card_create')).length, 0);
  await page.locator('#home-goal').fill('补一条冒烟测试');
  await page.locator('#home-goal').evaluate(input => {
    input.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
    input.form.requestSubmit();
    input.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
    input.form.requestSubmit();
  });
  assert.equal((await called(page, 'card_create')).length, 0);
  // 选词结束的同一次回车仍应被抑制。下一拍才是用户单独按的一次确认。
  await page.evaluate(() => new Promise(done => setTimeout(done,0)));
  await page.locator('#home-goal').press('Enter');
  await page.locator('#home-toast-text', { hasText: '卡出了' }).waitFor().catch(async error => {
    console.error('首页出卡', page.viewportSize(), await called(page, 'card_create'),
      await page.locator('#home-toast-text').textContent(), await page.locator('#home-compose-hint').textContent());
    throw error;
  });
  assert.deepEqual((await called(page, 'card_create')).at(-1), ['card_create', 'alpha', '补一条冒烟测试']);
  assert.equal(await page.locator('#home-goal').inputValue(), '');
  // 帮忙：开头写 @成员 就出给别人，本机不开工，进「出给别人」。
  await page.locator('#home-goal').fill('@bob 给导出加一个进度条');
  await page.locator('#home-goal').press('Enter');
  await page.locator('#home-toast-text', { hasText: '卡出给 bob 了' }).waitFor();
  assert.deepEqual(await called(page, 'card_give'), [['card_give', 'alpha', '给导出加一个进度条', 'bob']]);
  assert.equal((await called(page, 'card_create')).length, 1);
  assert.equal(await page.locator('#home-goal').inputValue(), '');

  await page.locator('.home-nav[data-page=projects]').click();
  await page.locator('#home-project-status', { hasText: '共 19 个项目' }).waitFor();
  const last = page.locator('#home-project-list li').nth(18);
  await last.getByRole('button', { name: '查旧卡 · project-18' }).click();
  const byId = last.getByRole('searchbox', { name: '工作号 · project-18' });
  await byId.fill('wk-20261212-1027-abcd');
  await byId.press('Enter');
  await last.getByText(/检查时刻表.*只有讨论，没有工程任务/).waitFor();
  assert.deepEqual(await called(page, 'vessel_task_lookup'), [['vessel_task_lookup', 'fixture-desk', 'project-18', 'wk-20261212-1027-abcd']]);
  await last.getByRole('button',{name:'原卡讨论'}).click();
  await dialog.getByText('这张卡的共享记录 · wk-20261212-1027-abcd').waitFor();
  assert.deepEqual((await called(page,'card_discussion')).at(-1),
    ['card_discussion','read','fixture-desk','project-18','wk-20261212-1027-abcd']);
  await dialog.getByRole('button',{name:'关闭讨论'}).click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(await called(page, 'vessel_project_readiness'), []);
  await last.getByRole('button', { name: '核对条件 · project-18' }).click();
  await last.getByText(/本机开工 不可用，.*未关联/).waitFor();
  await last.getByText(/拉取 可用 · 当前成员适用于此项目的公钥登记 4 枚/).waitFor();
  assert.deepEqual(await called(page, 'vessel_project_readiness'), [['vessel_project_readiness', 'project-18', 'repo-18']]);
  await last.getByRole('button', { name: '分派任务 · project-18' }).click();
  const goal = last.getByRole('textbox', { name: '给 project-18 出卡' });
  await goal.fill('本机未关联');
  await goal.press('Enter');
  assert.equal((await called(page, 'card_create')).length, 1);
  await last.getByRole('combobox', { name: '收件人 · project-18' }).fill('bob');
  await goal.fill('测试项目切换');
  await last.getByRole('combobox', { name: '验收方式 · project-18' }).selectOption('desktop_npm');
  await goal.press('Enter');
  await goal.waitFor({ state: 'hidden' });
  assert.deepEqual((await called(page, 'card_give')).at(-1), ['card_give', 'project-18', '测试项目切换', 'bob', 'desktop_npm']);
  assert.equal((await called(page, 'vessel_pull_project')).length, 0);
  await last.getByRole('button', { name: '拉取到本机 · project-18' }).click();
  await last.getByRole('button', { name: '打开本机项目 · project-18' }).waitFor();
  assert.deepEqual((await called(page, 'vessel_pull_project')).at(-1),
    ['vessel_pull_project', 'project-18', 'repo-18', '/fixture/vessel/repo-18']);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await auditA11y(page);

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
  await page.locator('#home-local-groups .home-line', { hasText: '额度' }).getByText('智能体没说用完').waitFor();
  // Orca 工作树：能清几棵、留着的为什么；真清一次（只在量时延的那个窗口大小上，省 5 秒）。
  const worktrees = page.locator('#home-local-groups .home-line', { hasText: 'Orca 工作树' });
  await worktrees.getByText('2 棵用完了，可以清理；1 棵留着：有没提交的改动').waitFor();
  if (timed) {
    await worktrees.getByRole('button', { name: '清理' }).click();
    await page.locator('#approval[open]').waitFor();
    await page.locator('#approve-button').click();
    await page.locator('#home-toast-text', { hasText: '清理了 2 棵工作树；1 棵没动：「清理日志目录」有没提交的改动' }).waitFor({ timeout: 9000 });
    const [tidied] = await called(page, 'card_tidy');
    assert.deepEqual(tidied[1].map(t=>[t.work_id,t.head,t.scope,t.project,t.key]),[
      ['wk-20261203-1700-a8b9','a'.repeat(40),'fixture-desk','alpha','tree0'],
      ['wk-20261203-1600-c0c0','b'.repeat(40),'fixture-desk','alpha','tree1'],
    ]);
    await worktrees.getByText('1 棵留着：有没提交的改动').waitFor();
    // 点「要改」时补的那一句，跟着交审查一起交。
    await page.locator('.home-nav[data-page=today]').click();
    await drafted.getByRole('button', { name: '看报告' }).click();
    await drawer.waitFor();
    assert.equal(await page.locator('#home-review-note').inputValue(), '空字符串的情况单独写一条测试');
    await page.locator('#home-drawer-acts').getByRole('button', { name: '要改', exact: true }).click();
    await page.locator('#home-toast-text', { hasText: '审查交了：要改' }).waitFor({ timeout: 9000 });
    assert.deepEqual((await called(page, 'card_review_submit')).map((item) => item.slice(2)), [['fail', false, '空字符串的情况单独写一条测试']]);
    await page.keyboard.press('Escape');
    await drawer.waitFor({ state: 'hidden' });
    await page.locator('.home-nav[data-page=local]').click();
    await worktrees.waitFor();
  }
  const local = await auditA11y(page);
  const count = await gates.count();
  const panels = await auditPanels(page, gates);
  await page.locator('.home-nav[data-page=today]').click();
  assert.equal(await gates.count(), 0, '断开连接后不保留旧身份的待办');
  assert.equal(await page.locator('#home-rows .home-row').count(), 0);
  const drawers = Object.values(panels);
  return {
    gates: count, a11y: a11y.violations + local.violations + drawers.reduce((sum, item) => sum + item.a11y, 0),
    contrast: Number(Math.min(contrast.minimum, ...drawers.map((item) => item.contrast)).toFixed(2)), delay,
    drawers: Object.fromEntries(Object.entries(panels).map(([name, item]) => [name, Number(item.contrast.toFixed(2))])),
  };
}
