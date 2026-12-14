import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { readFile, readdir } from 'node:fs/promises';
import { isAbsolute } from 'node:path';
import { pathToFileURL } from 'node:url';
import { installDesktopFixture } from '../scripts/e2e-fixture.mjs';
import { viewports, auditDesktop } from './ui-audit.mjs';
import { keyboardDesktop, panelDesktop } from './ui-keyboard.mjs';
import { auditDesktopOnboarding, auditDialogDismissal, auditPodOnboarding, auditPodStates, installOnboardingFixture } from './ui-onboarding.mjs';
import { assertBoundary, auditA11y, watchUiBoundaries } from './ui-guards.mjs';
import { enduranceTargets } from './ui-endurance.mjs';
import { auditHome, auditRecovery } from './ui-home.mjs';

const driver = process.env.BRIDGE_PLAYWRIGHT_MODULE;
assert(isAbsolute(driver || ''), 'Set BRIDGE_PLAYWRIGHT_MODULE to the installed Playwright entry');
const { chromium } = await import(pathToFileURL(driver).href);
const baseline = Boolean(process.env.BRIDGE_COMPARE_ROOT);
const root = baseline ? pathToFileURL(process.env.BRIDGE_COMPARE_ROOT + '/') : new URL('../../', import.meta.url);
const dist = new URL('desktop/dist/', root);
const assets = new Map([
  ['/', new URL('index.html', dist)],
  ...['/vessel.html','/app.css','/icon.svg','/pod.css','/vessel.css','/views/pod_shell.js','/views/pod_chat.js','/views/pod_weekly.js','/views/pod_plugins.js']
    .map((path) => [path,new URL('static' + path, root)]),
  ...(await readdir(new URL('assets/', dist))).map((name) => ['/assets/' + name,new URL('assets/' + name, dist)]),
]);
const mime = { html:'text/html', css:'text/css', js:'text/javascript', png:'image/png', svg:'image/svg+xml' };
const projects = ['alpha','beta'].map((name) => ({ project_id:name, name, access:name === 'alpha' ? 'owner' : 'handback' }));
const recent = ({ project_id }) => ({ ref:'refs/heads/review/' + project_id, head_sha:(project_id === 'alpha' ? 'a' : 'b').repeat(40), at:2000 });
const help = [{ status:'offered' }, { status:'accepted' }, { status:'returned' }];
const joinKey = '9a'.repeat(32);
const joinCanaries = { token:'bvl_' + 'x'.repeat(43), path:'/home/fixture/vessel-path-canary' };
const topics = Array.from({ length:20 }, (_, i) => ({ id:i+1, title:'话题 ' + (i+1) })).reverse();
const chats = topics.map(({ id }) => Array.from({ length:100 }, (_, i) =>
  ({ id:i+1, text:'话题消息 ' + id + ' #' + (i+1), kind:'message', author:'fixture', created_at:2000+i }))).reverse();
const json = (res, body) => res.writeHead(200, { 'Content-Type':'application/json' }).end(JSON.stringify(body));
const vesselBoot = (await readFile(assets.get('/vessel.html'), 'utf8')).match(/<script type="module">([\s\S]*?)<\/script>/)?.[1];
const vesselScriptHash = vesselBoot && createHash('sha256').update(vesselBoot).digest('base64');
let activePolls = 0;
const server = createServer(async (req, res) => {
  const { pathname, searchParams } = new URL(req.url, 'http://127.0.0.1');
  const script = pathname === '/vessel.html' && vesselScriptHash ? " 'sha256-" + vesselScriptHash + "'" : '';
  res.setHeader('Content-Security-Policy', "default-src 'none'; script-src 'self'" + script +
    "; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'");
  const file = assets.get(pathname);
  if (file) {
    const content = await readFile(file);
    return res.writeHead(200, { 'Content-Type':(mime[file.pathname.split('.').at(-1)] ?? 'application/octet-stream') + ';charset=utf-8' }).end(content);
  }
  if (pathname === '/pod') return res.writeHead(200, { 'Content-Type':'text/html;charset=utf-8' }).end(
    '<!doctype html><html lang="zh-CN"><meta name="viewport" content="width=device-width, initial-scale=1"><title>项目舱夹具</title><main id="pod"></main><script type="module" src="/boot.js"></script>');
  if (pathname === '/boot.js') return res.writeHead(200, { 'Content-Type':'text/javascript' }).end(
    'import { mount } from "/views/pod_shell.js"; mount(document.querySelector("#pod"), {memberId:"fixture"});');
  if (pathname === '/api/vessel/pod') {
    const project = projects.find(({ project_id }) => project_id === searchParams.get('project'));
    return json(res, project ? { project, branches:[recent(project)] } : { projects, owner:true });
  }
  if (pathname === '/api/vessel/clean/public-key') return json(res, { public_key:joinKey, ...joinCanaries });
  if (pathname === '/api/status') return json(res, { data:{ projects_live:{ git:{ repos: projects.map(({ project_id }) => ({
    name:project_id, gitmeta:{ repo:`mirror-${project_id}` }, ...joinCanaries,
  })) } } } });
  const part = /^\/v1\/projects\/(?:alpha|beta)\/(threads|help|link)(?:\/(\d+)\/(messages|artifacts))?$/.exec(pathname);
  if (!part) return res.writeHead(204).end();
  if (part[1] === 'link') {
    activePolls += 1;
    const timer = setTimeout(() => json(res, []), 500);
    res.once('close', () => { clearTimeout(timer); activePolls -= 1; });
  } else if (part[1] === 'threads' && !part[2]) json(res, topics);
  else if (part[1] === 'help') json(res, help);
  else if (part[3] === 'messages') json(res, (chats[Number(part[2])-1] || [])
    .filter((row) => row.id < (Number(searchParams.get('before')) || 101)).slice(-75));
  else json(res, []);
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const base = 'http://127.0.0.1:' + server.address().port;
const browserOptions = { args:['--no-proxy-server'], executablePath:process.env.BRIDGE_CHROMIUM };
const browser = await chromium.launch(browserOptions);
const errors = [], foreign = [];

function largeDiff() {
  const shell = window.__TAURI_INTERNALS__;
  const invoke = shell.invoke;
  const data = Array.from({ length:50000 }, (_, i) => {
    const file = 'src/file-' + String(Math.floor(i / 250)).padStart(3,'0') + '.ts';
    if (i % 250 === 0) return { kind:'meta', text:'diff --git a/' + file + ' b/' + file };
    if (i % 250 === 1) return { kind:'meta', text:'+++ b/' + file };
    if ([2,100,200].includes(i % 250)) return { kind:'hunk', text:'@@ -1 +1 @@ hunk ' + i };
    return { kind:'add', text:'+ line ' + i + (i % 250 === 3 ? ' search-canary' : '') };
  });
  shell.invoke = (command, args) => command === 'local_git_diff_window'
    ? Promise.resolve({ hash:'fixture', start:args.start, total_lines:data.length, lines:data.slice(args.start,args.start+args.limit) })
    : invoke(command,args);
  const frame = window.requestAnimationFrame.bind(window);
  window.pecanFrames = [];
  window.requestAnimationFrame = (callback) => frame((time) => {
    const start = performance.now();
    callback(time);
    if (window.pecanMeasuring) window.pecanFrames.push(performance.now()-start);
  });
}

async function usePage(context, path, native = false) {
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => { if (message.type() === 'error') errors.push(message.text()); });
  await page.route('**/*', (route) => {
    const { origin } = new URL(route.request().url());
    if (origin === base) return route.continue();
    foreign.push(origin);
    return route.abort();
  });
  await page.addInitScript(watchUiBoundaries);
  if (native) {
    const fixture = native === 'onboarding' ? installOnboardingFixture : largeDiff;
    await page.addInitScript({ content:'(' + installDesktopFixture.toString() + ')();(' + fixture.toString() + ')();' });
  }
  await page.goto(base + path);
  return page;
}

async function testDiff(page) {
  const log = page.locator('#git-diff');
  await log.locator('[data-line]').first().waitFor();
  const measured = await log.evaluate(async (box) => {
    let mounted = 0;
    const gaps = [];
    let previous;
    const longTasks = [];
    const observer = new PerformanceObserver((list) => longTasks.push(...list.getEntries().map((entry) => entry.duration)));
    observer.observe({ type:'longtask' });
    window.pecanMeasuring = true;
    for (let i = 0; i < 100; i += 1) {
      box.scrollTop = i * 499 * 20;
      const time = await new Promise(requestAnimationFrame);
      if (previous !== undefined) gaps.push(time-previous);
      previous = time;
      mounted = Math.max(mounted, box.querySelectorAll('[data-line]').length);
    }
    await new Promise(requestAnimationFrame);
    observer.disconnect();
    window.pecanMeasuring = false;
    return { mounted, maxFrameMs:Math.max(...window.pecanFrames), frames:window.pecanFrames.length,
      maxRafGapMs:Math.max(...gaps), longTasks:longTasks.length };
  });
  assert(measured.frames >= 100);
  if (!baseline) {
    assert(measured.mounted <= 60 && measured.maxFrameMs < 16 && measured.longTasks === 0, JSON.stringify(measured));
    const nav = page.locator('#diff-nav');
    await nav.locator('summary').click();
    await page.waitForFunction(() => document.querySelector('#diff-files').options.length === 201);
    await nav.getByLabel('文件目录').selectOption('49750');
    await log.getByText('@@ -1 +1 @@ hunk 49752', { exact:true }).waitFor();
    await nav.getByRole('button', { name:'下一处' }).click();
    await nav.getByText(/1 \/ 600 个 hunk/).waitFor();
    await nav.getByLabel('搜索差异').fill('SEARCH-CANARY');
    await nav.getByRole('button', { name:'查找' }).click();
    await nav.getByText('200 处匹配', { exact:true }).waitFor();
    await nav.getByRole('button', { name:'下一处' }).click();
    await log.getByText('+ line 3 search-canary', { exact:true }).waitFor();
    await nav.locator('summary').click();
  }
  return measured;
}

const loops = 500;
const warmup = 800;
// Baseline samples on Chromium also drift by a few KiB between batches after collection.
const heapGrowthStepKiB = 4;
async function installEnduranceDrivers(desktop, pod) {
  await desktop.evaluate(() => { window.runPecanBatch = async (n) => {
    for (let i = 0; i < n; i += 1) {
      for (const view of ['terminal','workbench']) document.querySelector('nav [data-view="' + view + '"]').click();
      document.querySelector('#shortcuts').click();
      const modal = document.querySelector('#shortcut-dialog');
      if (!modal.open) throw new Error('shortcut modal did not open');
      const closed = new Promise((done) => modal.addEventListener('close', done, { once:true }));
      modal.querySelector('button[value=cancel]').click();
      await closed;
    }
  }; });
  await pod.evaluate(() => { window.runPecanBatch = async (n) => {
    const panels = () => [...document.querySelectorAll('[role=tab]')];
    const chatRoot = () => document.querySelector('[role=tabpanel]:not([hidden]) > div')?.shadowRoot;
    const wait = async (predicate) => {
      const deadline = performance.now() + 5000;
      while (!predicate()) {
        if (performance.now() > deadline) throw new Error('topic switch timed out');
        await new Promise((done) => setTimeout(done, 0));
      }
    };
    for (let i = 0; i < n; i += 1) {
      if (i % 10 === 0) {
        const project = location.hash.endsWith('alpha') ? 'beta' : 'alpha';
        // Exercise the same routing and disposal without benchmarking browser history growth.
        history.replaceState(null, '', '#pod?project=' + project);
        window.dispatchEvent(new HashChangeEvent('hashchange'));
        await wait(() => document.querySelector('h1')?.textContent === project);
      }
      panels()[0].click();
      panels()[3].click();
      const root = chatRoot();
      const topic = String((i % 2) + 1);
      await wait(() => root?.querySelector('[data-thread="' + topic + '"]'));
      root.querySelector('[data-thread="' + topic + '"]').click();
      await wait(() => root.querySelector('.messages').textContent.includes('话题消息 ' + topic + ' #100'));
    }
  }; });
}

const batchRun = async (page, count) => {
  // Chromium defers dialog close events for a background target on Windows.
  await page.send('Page.bringToFront');
  return page.evaluate((n) => window.runPecanBatch(n), count);
};

async function endurance(memoryBrowser) {
  const init = (fn) => '(' + fn.toString() + ')();';
  const guard = init(watchUiBoundaries);
  const run = await enduranceTargets(memoryBrowser,errors,[
    { url:base + '/',source:guard + init(installDesktopFixture) + init(largeDiff) },
    { url:base + '/pod#pod?project=alpha',source:guard },
  ]);
  const [desktop,pod] = run.targets;
  const samples = [[], []];
  try {
    await pod.evaluate(async () => {
      const until = performance.now()+5000;
      while (!document.querySelectorAll('[role=tab]')[3]) {
        if (performance.now() > until) throw Error('project tabs missing');
        await new Promise((done) => setTimeout(done,10));
      }
      document.querySelectorAll('[role=tab]')[3].click();
    });
    await installEnduranceDrivers(desktop,pod);
    // Warm Chrome’s compiled code and caches before sampling retained heap.
    await batchRun(desktop,warmup);
    await batchRun(pod,warmup);
    for (let batch = 0; batch <= loops/100; batch += 1) {
      if (batch) {
        await batchRun(desktop,100);
        await batchRun(pod,100);
      }
      // Compare the same resting view each time, after canceled long polls have drained.
      await pod.evaluate(() => document.querySelector('[role=tab]').click());
      for (let i=0; !baseline && activePolls && i<100; i+=1) await new Promise((done) => setTimeout(done,10));
      if (!baseline) assert.equal(activePolls,0,'hidden chat retained its long poll');
      for (const [n,target] of run.targets.entries()) {
        await target.send('Page.bringToFront');
        await target.send('HeapProfiler.collectGarbage');
        const [heap,dom] = await Promise.all([target.send('Runtime.getHeapUsage'),target.send('Memory.getDOMCounters')]);
        samples[n].push({ heapKiB:Math.round(heap.usedSize/1024), ...dom });
      }
    }
    if (!baseline) for (const series of samples) {
      const last = series.at(-1), first = series[0];
      assert(last.documents <= first.documents && last.nodes <= first.nodes + 12 &&
        last.jsEventListeners <= first.jsEventListeners + 2, JSON.stringify(series));
      assert(last.heapKiB - first.heapKiB < 256 && !series.slice(1).every((r,i) => r.heapKiB - series[i].heapKiB >= heapGrowthStepKiB), JSON.stringify(samples));
    }
    await assertBoundary(desktop);
    await assertBoundary(pod);
    return { loops, warmup, heapGrowthStepKiB, sampling:'JIT disabled, no inspector network capture, after draining hidden-chat requests', desktop:samples[0], pod:samples[1] };
  } finally { await run.close(); }
}

try {
  const only = process.argv.slice(2).find((arg) => arg.endsWith('-only'));
  const matrix = [];
  if (!baseline && (!only || only === '--matrix-only')) for (const viewport of viewports) {
    const context = await browser.newContext({ viewport, reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const page = await usePage(context,'/#workbench',true);
      const layout = await auditDesktop(page,viewport);
      const a11y = await auditA11y(page);
      await assertBoundary(page);
      matrix.push({ ...layout,a11y });
    }
    finally { await context.close(); }
  }
  const home = [];
  if (!baseline && (!only || only === '--home-only')) {
    const context = await browser.newContext({viewport:{width:1440,height:900}, reducedMotion:'reduce', serviceWorkers:'block'});
    try {
      const page = await usePage(context,'/',true);
      await auditRecovery(page);
      await assertBoundary(page);
    } finally { await context.close(); }
  }
  if (!baseline && (!only || only === '--home-only')) for (const [index, viewport] of viewports.entries()) {
    const context = await browser.newContext({ viewport, reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const page = await usePage(context,'/',true);
      home.push({ ...viewport, ...await auditHome(page, { timed:index === 2 }) });
      await assertBoundary(page);
    } finally { await context.close(); }
  }
  const keyboard = [];
  let panels;
  const podOnboarding = [];
  const dialogDismissal = [];
  let desktopOnboarding;
  let podStates;
  if (!baseline && (!only || only === '--keyboard-only')) for (const viewport of viewports) {
    const context = await browser.newContext({ viewport, reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const page = await usePage(context,'/#workbench',true);
      keyboard.push({ ...viewport,tree:await keyboardDesktop(page) });
      await assertBoundary(page);
    } finally { await context.close(); }
  }
  if (!baseline && (!only || only === '--panels-only')) {
    const context = await browser.newContext({ viewport:{ width:1440,height:900 }, reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const page = await usePage(context,'/#workbench',true);
      panels = await panelDesktop(page);
      await assertBoundary(page);
    } finally { await context.close(); }
  }
  if (!baseline && (!only || only === '--dialog-close-only')) for (const viewport of viewports) {
    const context = await browser.newContext({ viewport, reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const page = await usePage(context,'/#workbench',true);
      dialogDismissal.push({ ...viewport, ...await auditDialogDismissal(page) });
      await assertBoundary(page);
    } finally { await context.close(); }
  }
  if (!baseline && (!only || only === '--onboarding-only')) for (const [index, viewport] of viewports.entries()) {
    const context = await browser.newContext({ viewport, permissions:['clipboard-read','clipboard-write'], reducedMotion:'reduce', serviceWorkers:'block' });
    try {
      const project = projects[index % projects.length];
      const pod = await usePage(context, '/vessel.html#pod?project=' + project.project_id);
      const row = recent(project);
      const { json, ...audit } = await auditPodOnboarding(pod, { origin:base, project:project.project_id,
        key:joinKey, canaries:Object.values(joinCanaries), branch:row.ref.slice(11), commit:row.head_sha.slice(0,12),
        offered:'1', topics:String(topics.length) });
      podOnboarding.push({ ...viewport, role:project.access, ...audit });
      await assertBoundary(pod);
      if (index === viewports.length - 1) {
        const desktop = await usePage(context, '/#workbench', 'onboarding');
        desktopOnboarding = await auditDesktopOnboarding(desktop, json);
        await assertBoundary(desktop);
      }
    } finally { await context.close(); }
  }
  if (!baseline && (!only || only === '--onboarding-only')) {
    const context = await browser.newContext({ viewport:{width:1280,height:800},
      permissions:['clipboard-read','clipboard-write'], reducedMotion:'reduce', serviceWorkers:'block' });
    try { podStates = await auditPodStates(context, { origin:base, projects, key:joinKey, canaries:joinCanaries }); }
    finally { await context.close(); }
  }
  if (only && only !== '--perf-only') {
    assert.deepEqual(errors,[]);
    assert.deepEqual(foreign,[]);
    console.log(JSON.stringify({ matrix,home,keyboard,panels,podOnboarding,desktopOnboarding,podStates,dialogDismissal,errors,foreign }));
  } else {
    const context = await browser.newContext({ viewport:{ width:1440,height:900 }, reducedMotion:'reduce', serviceWorkers:'block' });
    const desktop = await usePage(context,'/#workbench',true);
    const perf = await testDiff(desktop);
    const pod = await usePage(context,'/pod#pod?project=alpha');
    await pod.getByRole('tab', { name:'项目群聊' }).click();
    const messages = pod.locator('.messages > li[data-kind]');
    await messages.last().waitFor();
    const chatRows = await messages.count();
    if (!baseline) {
      assert.equal(chatRows,60);
      await pod.getByRole('button', { name:'更早消息' }).click();
      await pod.getByText('话题消息 20 #40',{exact:true}).waitFor();
      assert.equal(await messages.count(),40);
      await pod.getByRole('button', { name:'返回最新' }).click();
      await pod.getByText('话题消息 20 #100',{exact:true}).waitFor();
    }
    await assertBoundary(desktop);
    await assertBoundary(pod);
    await context.close();
    // Keep compiled-code growth out of retained heap samples. The frame benchmark uses normal JIT.
    const memoryBrowser = await chromium.launch({ ...browserOptions, args:[...browserOptions.args, '--js-flags=--jitless'] });
    let memory;
    try { memory = await endurance(memoryBrowser); }
    finally { await memoryBrowser.close(); }
    assert.deepEqual(errors,[]);
    assert.deepEqual(foreign,[]);
    console.log(JSON.stringify({ chromium:browser.version(), baseline, lines:50000, files:200, messages:2000,
      chatRows, perf, memory, matrix, home, keyboard, panels, podOnboarding, desktopOnboarding, podStates, dialogDismissal, errors, foreign, unsafeDom:0, csp:0 }));
  }
} finally {
  await browser.close();
  await new Promise((done) => server.close(done));
}
