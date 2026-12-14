// 完全截获页面加载和 Tauri 调用。仅用共享来源样例，绝不建立真实舰艇连接。
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from 'vite';
import { assertBoundary, auditA11y, watchUiBoundaries } from '../src/ui-guards.mjs';

const root = fileURLToPath(new URL('../',import.meta.url));
const modulePath = process.env.BRIDGE_PLAYWRIGHT_MODULE;
const { chromium } = await import(modulePath ? pathToFileURL(modulePath).href : 'playwright');
const result = await build({ root,configFile:false,envDir:false,logLevel:'error',
  build:{ write:false,lib:{ entry:resolve(root,'src/home-discussion.ts'),formats:['es'],fileName:'discussion' } } });
const js = (Array.isArray(result) ? result[0] : result).output.find(item=>item.type==='chunk').code;
const css = (await Promise.all(['home','home-discussion'].map(name=>readFile(resolve(root,'src',name+'.css'),'utf8')))).join('\n');

function installFixture() {
  window.card = { scope:'first',project:'alpha',work_id:'wk-20261213-0800-abcd' };
  window.calls = [];
  window.posts = new Map();
  window.__TAURI_INTERNALS__ = { invoke:async (command,args) => {
    const { query,...origin } = args;
    if (command === 'vessel_task_lookup' && window.receipt) return {...origin,task:true,head_sha:window.head};
    window.calls.push({ command,args });
    if (window.pause) {
      window.pause=false;
      await new Promise(resolve=>window.resume=resolve);
    }
    if (window.denied) throw 'discussion_denied';
    if (window.offline) throw 'discussion_unavailable';
    const member_id = origin.scope === 'first' ? 'me':'other';
    const text = member_id === 'other' ? '另一位成员' : origin.project === 'beta' ? '第二个项目' : '同一条目标';
    const goal = { work_id:origin.work_id, kind:window.receipt ? 'receipt':'goal', at:1797120000, summary:text,
      source_id:(window.changed ? 'c':'a').repeat(64), sha256:'b'.repeat(64) };
    const earlier = { ...goal, source_id:'e'.repeat(64),kind:'summary',summary:'更早的摘要' };
    const reply = { ...origin,member_id,thread_id:13,offset:0,next_offset:100,sources:[goal],confirmed:null };
    if (window.wrong) reply.member_id='replaced';
    if (window.bad) reply.sources.push({ ...goal,kind:'session',summary:'未经批准的私聊' });
    if (query.op === 'ask') {
      if (query.target_id !== goal.source_id || query.target_sha256 !== goal.sha256) throw 'discussion_changed';
      if (!window.posts.has(query.request_id)) window.posts.set(query.request_id,{
        ...goal,kind:'followup',source_id:'f'.repeat(64),target_id:goal.source_id,summary:query.text,
      });
      if (window.lose) { window.lose=false; throw 'discussion_unavailable'; }
      reply.confirmed={ message_id:17,request_id:query.request_id,target_id:goal.source_id,source_id:'f'.repeat(64) };
    }
    if (member_id === 'me' && origin.project === 'alpha') reply.sources.push(...window.posts.values());
    if (query.offset===100 || query.source_id===earlier.source_id) {
      Object.assign(reply,{ sources:[earlier],offset:100,next_offset:null });
    }
    if (query.source_id && !reply.sources.some(item=>item.source_id===query.source_id)) throw 'discussion_changed';
    return reply;
  } };
}

const html = '<!DOCTYPE html><html lang="zh-CN"><meta charset="utf-8"><title>讨论</title>' +
  '<link rel="stylesheet" href="/style.css"><body class="home" style="display:block">' +
  '<aside style="max-width:440px"><section id="anchor"></section></aside>' +
  '<script type="module">import {setupDiscussion} from "./discussion.js";' +
  'window.ui=setupDiscussion(document.querySelector("#anchor")); ui.show(card,false);</script></body></html>';
const browser = await chromium.launch({args:['--no-proxy-server']});
const page = await browser.newPage({serviceWorkers:'block',viewport:{ width:1070,height:810 }});
const errors=[];
page.on('pageerror',error=>errors.push(error.message));
page.setDefaultTimeout(5000);
await page.addInitScript(watchUiBoundaries);
await page.addInitScript(installFixture);
const base = 'http://localhost/';
await page.route('**/*',route=>{
  const url=route.request().url();
  if (url===base) return route.fulfill({contentType:'text/html',body:html});
  if (url===base+'style.css') return route.fulfill({contentType:'text/css',body:css});
  if (url===base+'discussion.js') return route.fulfill({contentType:'text/javascript',body:js});
  return route.abort();
});
const visible=text=>page.getByText(text,{exact:false}).first().waitFor({state:'visible'});
const button=name=>page.getByRole('button',{name,exact:true}).first();
const click=name=>button(name).click();
const input=page.getByRole('textbox',{name:'在原卡追问'});
const asks=()=>page.evaluate(()=>calls.filter(item=>item.args.query.op==='ask'));
const text=()=>page.locator('body').textContent();
try {
  await page.goto(base);
  await page.waitForFunction(()=>window.ui);
  assert.equal(await page.evaluate(()=>calls.length),0);
  await page.locator('.home-question summary').click();
  await visible('同一条目标');
  await click('较早一页');
  await visible('更早的摘要');
  await click('引用追问');
  await input.fill('先保留问题');
  await page.evaluate(()=>{ui.close();ui.open(card);});
  await input.waitFor();
  assert.equal(await input.inputValue(),'先保留问题');
  assert.match(await text(),/更早的摘要/);
  await click('放弃本稿');
  await click('较新一页');
  await visible('同一条目标');
  await click('引用追问');
  await input.fill('如何确认这次结果？');
  await input.dispatchEvent('compositionstart');
  await page.evaluate(()=>ui.open(card));
  await input.press('Enter');
  assert(await button('发送追问').isDisabled());
  await input.dispatchEvent('compositionend');
  await input.fill('如何确认这次结果？');
  assert.equal((await asks()).length,0);
  console.log('跨视图恢复原卡、分页和中文选字',await auditA11y(page));
  await page.evaluate(()=>{window.lose=true;});
  await click('发送追问');
  await visible('发送结果未核实');
  assert.doesNotMatch(await text(),/同一条目标/);
  await page.evaluate(()=>{ui.close();ui.show(card,false);});
  await input.waitFor();
  assert.equal(await input.getAttribute('readonly'),'');
  assert.equal((await asks()).length,1);
  await click('用原请求号重试');
  await visible('追问已写入原卡讨论');
  const sent=await asks();
  assert.equal(sent.length,2);
  assert.deepEqual(sent[0],sent[1]);
  assert.match(sent[0].args.query.request_id,/^[0-9a-f]{32}$/);
  assert.equal(await page.evaluate(()=>posts.size),1);
  await click('查看原问题');
  await visible('返回追问');
  assert.match(await page.locator('[data-current=true]').innerText(),/同一条目标/);
  await click('返回追问');
  await page.locator('[data-current=true]').filter({hasText:'如何确认'}).waitFor();
  console.log('回执丢失后同号人工重试，只保留一条追问，来源和问题可双向定位');

  await page.evaluate(()=>{ui.close();ui.open({ ...card,project:'beta' });});
  await visible('第二个项目');
  assert.doesNotMatch(await text(),/如何确认|同一条目标/);
  await click('引用追问');
  await input.fill('这次不能跟着换到新版本');
  await page.evaluate(()=>{window.changed=true;});
  await click('刷新讨论');
  await visible('原引用或版本已变化');
  assert.equal(await input.count(),0);
  assert.equal(await button('发送追问').count(),0);
  assert.equal((await asks()).length,2);
  await click('放弃本稿');
  await page.evaluate(()=>{ui.close();ui.open(card);});
  await visible('同一条目标');
  await click('引用追问');
  await input.fill('不能再发');
  await page.evaluate(()=>ui.show(card,true));
  await visible('当前只读');
  assert.equal(await input.count(),0);
  assert.equal(await button('发送追问').count(),0);
  assert.equal(await button('引用追问').count(),0);
  await page.evaluate(()=>{window.offline=true;});
  await click('刷新讨论');
  await visible('暂时无法核实');
  assert.doesNotMatch(await text(),/同一条目标|如何确认/);
  await page.evaluate(()=>{window.offline=false;window.changed=false;});
  await click('重新读取讨论');
  await visible('同一条目标');
  await page.evaluate(()=>{window.denied=true;});
  await click('刷新讨论');
  await visible('原卡或成员权限无法确认');
  assert.doesNotMatch(await text(),/同一条目标|如何确认/);

  await page.evaluate(()=>{window.denied=false;window.bad=true;});
  await click('重新读取讨论');
  await visible('原卡或成员权限无法确认');
  assert.doesNotMatch(await text(),/未经批准的私聊|同一条目标/);
  await page.evaluate(()=>{window.bad=false;});
  await click('重新读取讨论');
  await visible('同一条目标');
  await page.evaluate(()=>{window.wrong=true;});
  await click('刷新讨论');
  await visible('原卡或成员权限无法确认');
  await page.evaluate(()=>{window.wrong=false;window.pause=true;});
  await click('重新读取讨论');
  await page.waitForFunction(()=>!!window.resume);
  await page.setViewportSize({width:390,height:780});
  await page.evaluate(()=>{ui.open({...card,scope:'second'});window.resume();});
  await visible('另一位成员');
  assert.doesNotMatch(await text(),/同一条目标|如何确认|先保留问题/);
  assert(!await page.locator('dialog').evaluate(el=>el.scrollWidth>el.clientWidth));
  console.log('旧目标、同号异项目、只读、撤权、未授权摘要、离线与迟到响应受控',await auditA11y(page));
  await page.keyboard.press('Escape');
  await page.locator('dialog').waitFor({state:'hidden'});
  await page.evaluate(()=>ui.clear());
  assert.doesNotMatch(await text(),/另一位成员/);
  assert.deepEqual(await page.evaluate(()=>[localStorage.length,sessionStorage.length]),[0,0]);
  const log=await page.evaluate(()=>window.calls);
  assert(log.every(({command,args})=>command==='card_discussion' && args.work_id==='wk-20261213-0800-abcd' &&
    (!('text' in args.query) || (args.scope==='first' && args.project==='alpha'))));
  assert.equal((await asks()).length,2);
  assert.deepEqual(errors,[]);
  await assertBoundary(page);
  console.log('所有调用均限原卡讨论，未写入浏览器存储',log.length);
  await page.evaluate(()=>{ window.receipt=true;window.head='a'.repeat(40);posts.clear();ui.open(card); });
  await visible('附上四机复测摘要');
  const batch_id='b'.repeat(32), checked_at=1797120001;
  const sha256='1'.repeat(64), version='0.4.4', installer_sha256='2'.repeat(64);
  const report={schema:1,operation:'verify',task_receipt:false,project:'alpha',work_id:'wk-20261213-0800-abcd',
    batch_id,head_sha:'a'.repeat(40),build_commit:'c'.repeat(40),version,started_at:checked_at-1,
    checked_at,expires_at:checked_at+7199,passed:true,verified:4,total:4,
    devices:['win-laptop','win-desktop','ubuntu','mac'].map((device,i)=>{
      const instance_id=String(i+1).repeat(32),device_id_sha256=String(i+1).repeat(64);
      return {device,device_id_sha256,status:'verified',platform:['win32','win32','linux','darwin'][i],
        binary_sha256:sha256,installer_sha256,manifest_sha256:'f'.repeat(64),
        actual:{device_id_sha256,online:true,installer_sha256,batch_id,observed_at:checked_at,
          installed:{version,sha256},process:{version,sha256,pid:1,running:true,started_at:checked_at-4,instance_id},
          retest:{batch_id,at:checked_at,passed:true,instance_id,project_count:21,projects_sha256:'a'.repeat(64)}}};
    }) };
  const attach = async obj => {
    const open=page.waitForEvent('filechooser');
    await click('附上四机复测摘要');
    await (await open).setFiles({ name:batch_id+'.result.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(obj)) });
  };
  await attach({...report,work_id:null});
  await visible('请选这张卡当前交回版本');
  await attach(report);
  const preview=page.getByRole('textbox',{name:'核对复测摘要'});
  await preview.waitFor();
  assert.equal(await preview.isEditable(),false);
  assert.equal((await asks()).length,2);
  await page.evaluate(()=>{window.head='d'.repeat(40);});
  await click('发送复测摘要');
  await visible('交回版本或权限无法确认');
  assert.equal((await asks()).length,2);
  await page.evaluate(()=>{window.head='a'.repeat(40);});
  await click('发送复测摘要');
  await visible('复测摘要已写入原卡讨论');
  assert.equal((await asks()).length,3);
  assert.equal((await asks()).at(-1).args.query.request_id,batch_id);
  assert.deepEqual(errors,[]);
  await assertBoundary(page);
  console.log('四机报告只发摘要，未绑定、预览和版本变化均未提交');
} finally {
  await browser.close();
}
