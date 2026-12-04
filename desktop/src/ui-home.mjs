import assert from 'node:assert/strict';
import { documentContrast } from '../scripts/e2e-contrast.mjs';
import { auditA11y } from './ui-guards.mjs';

const calls = (page) => page.evaluate(() => window.__bridgeSmoke.map(([command, ...args]) => [command, ...args]));
const called = async (page, command) => (await calls(page)).filter(([name]) => name === command);
const panel = (page) => page.locator('#home-panel');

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
  assert.deepEqual(await page.locator('#home-drawer-acts button').allTextContents(), ['通过', '要改', '在 Orca 里打开']);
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
  assert.equal(await page.locator('#home-rows .home-row-sub').nth(2).textContent(), '给 carol · 进展：目录写好了 · 3 分钟前');
  assert.equal(await page.locator('#home-rows .home-row').nth(1).getByRole('button', { name: '合并', exact: true }).count(), 1);
  await page.locator('#home-tab-given').press('ArrowRight');
  assert.equal(await page.locator('#home-tab-doing').getAttribute('aria-selected'), 'true');

  // 第 5 步：清理用完的工作树（5 秒内可撤销），风向在「今天」页底下，点开在浏览器里看。
  const tidyGate = gates.filter({ hasText: '清理 2 棵用完的工作树' });
  assert.equal(await tidyGate.locator('.home-gate-tag').textContent(), '清理建议');
  assert.equal(await tidyGate.locator('.home-gate-line').textContent(), '「修复导出文件名乱码」「改按钮颜色」：卡都合并了、审查都交了');
  await tidyGate.getByRole('button', { name: /^清理/ }).click();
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

  await page.locator('#home-goal').fill('补一条冒烟测试');
  await page.locator('#home-goal').press('Enter');
  await page.locator('#home-toast-text', { hasText: '卡出了' }).waitFor();
  assert.deepEqual((await called(page, 'card_create')).at(-1), ['card_create', 'alpha', '补一条冒烟测试']);
  assert.equal(await page.locator('#home-goal').inputValue(), '');
  // 帮忙：开头写 @成员 就出给别人，本机不开工，进「出给别人」。
  await page.locator('#home-goal').fill('@bob 给导出加一个进度条');
  await page.locator('#home-goal').press('Enter');
  await page.locator('#home-toast-text', { hasText: '卡出给 bob 了' }).waitFor();
  assert.deepEqual(await called(page, 'card_give'), [['card_give', 'alpha', '给导出加一个进度条', 'bob']]);
  assert.equal((await called(page, 'card_create')).length, 1);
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
  await page.locator('#home-local-groups .home-line', { hasText: '额度' }).getByText('智能体没说用完').waitFor();
  // Orca 工作树：能清几棵、留着的为什么；真清一次（只在量时延的那个窗口大小上，省 5 秒）。
  const worktrees = page.locator('#home-local-groups .home-line', { hasText: 'Orca 工作树' });
  await worktrees.getByText('2 棵用完了，可以清理；1 棵留着：有没提交的改动').waitFor();
  if (timed) {
    await worktrees.getByRole('button', { name: '清理' }).click();
    await page.locator('#home-toast-text', { hasText: '清理了 2 棵工作树；1 棵没动：「清理日志目录」有没提交的改动' }).waitFor({ timeout: 9000 });
    assert.deepEqual(await called(page, 'card_tidy'), [['card_tidy']]);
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
  await gates.first().waitFor();
  const drawers = Object.values(panels);
  return {
    gates: count, a11y: a11y.violations + local.violations + drawers.reduce((sum, item) => sum + item.a11y, 0),
    contrast: Number(Math.min(contrast.minimum, ...drawers.map((item) => item.contrast)).toFixed(2)), delay,
    drawers: Object.fromEntries(Object.entries(panels).map(([name, item]) => [name, Number(item.contrast.toFixed(2))])),
  };
}
