'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const {chromium}=require('playwright-core');
const {setup}=require('./message-fixture.cjs');
const {write}=require('./vessel-fixture.cjs');
const {Local}=require('/bundle/services/messages/local.cjs');
const connector=require('/files/connector.cjs');
const {createDeviceAccess}=require('/files/handler.cjs');

test('fresh desktop component, real isolated vessel, temporary device and revoked access',{timeout:60000},async t=>{
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  assert.equal(process.env.HOME,'/home/test');
  let accepted=false, approvals=0, installs=0, directory, opens=0, requests=0;
  const registration={}, owner={};
  const ctx={owner,active:()=>true,network:()=> 'unverified',registration:()=>directory||registration,
    healthy:()=>Boolean(directory?.current()),available:()=>!directory,
    approve:async current=>{approvals++;return current() && accepted;},
    install:view=>{directory=view;installs++;}};
  const browser=await chromium.launch({executablePath:'/chromium/chrome-headless-shell',args:['--disable-dev-shm-usage']});
  t.after(()=>browser.close());
  const page=await browser.newPage({viewport:{width:360,height:780}});
  page.setDefaultTimeout(4500);
  const check=createDeviceAccess();
  const results=[];
  await page.exposeFunction('check',async data=>{
    requests++;
    const r=await check(data,connector,ctx);
    results.push(r.data?.status||r.error||(r.data?.refreshed?'renewed':'unknown'));
    return r;
  });
  await page.exposeFunction('openTasks',()=>{opens++;});
  const panel=async()=>{
    await page.goto('about:blank');
    await page.setContent('<!doctype html><html lang="zh-CN"><meta charset="utf-8"><div id="app"></div></html>');
    await page.addStyleTag({path:'/files/style.css'});
    await page.addScriptTag({path:'/files/panel.js'});
  };
  const click=name=>page.getByRole('button',{name,exact:true}).click();
  const see=async text=>{try{await page.getByText(text,{exact:false}).first().waitFor();}catch{throw Error('missing '+text+' after '+results.join(','));}};
  await panel();
  await click('只用本机');
  assert.equal(requests,0);
  await click('检查权限'); await see('未发现本机授权');
  assert.equal(await page.locator('select').count(),0);
  // The administrator is simulated by provisioning the test identity once,
  // using only temporary credentials in this network namespace.
  const f=await setup(t,{skipWorker:true,desktop:true});
  const local=new Local(f.gateway,f.room,{desktop:'read'});
  await local.listen();t.after(()=>local.close());
  const address=page.getByPlaceholder('留空使用已绑定地址');
  await address.fill('https://example.invalid');
  await click('检查权限');await see('地址与本机已绑定的舰艇不符');
  const start=performance.now();
  await address.fill(f.endpoint);
  await click('检查权限'); await see('可阅读对话');
  const elapsedMs=Math.round(performance.now()-start);
  assert.equal(await page.getByRole('combobox').inputValue(),'demo');
  assert.equal(await page.evaluate(()=>document.body.scrollWidth<=innerWidth),true);
  await click('打开共享任务');assert.equal(opens,1);
  assert.equal(approvals,0);
  await page.getByText('查看脱敏摘要').click();
  const summary=await page.getByLabel('脱敏摘要').inputValue();
  assert.doesNotMatch(summary,/demo|workstation|127\.0|bvl_|http|laptop|alice/);
  await page.getByText('查看脱敏摘要').click();
  const fix=async()=>{
    const button=page.getByRole('button',{name:'修复已选项'});
    assert.ok(await button.isDisabled());
    await page.getByRole('checkbox').check();await button.click();
  };
  await fix();await see('已取消');
  assert.equal(installs,0);
  accepted=true;
  await click('检查权限'); await see('可阅读对话');await fix();
  await see('新列表已重新核实');assert.equal(installs,1);assert.equal(approvals,2);
  assert.equal(await page.getByRole('checkbox').count(),0);
  await panel();await click('检查权限');await see('可阅读对话');
  assert.equal(installs,1);
  await f.stop();await click('重新检查');await see('未连上舰艇');
  assert.equal(await page.getByRole('combobox').count(),0);
  await f.start();await click('重新检查');await see('可阅读对话');
  write(f.sessions,{tokens:{},sessions:{}});
  await click('重新检查');await see('舰艇拒绝');
  assert.equal(await page.locator('select').count(),0);
  assert.equal(await page.getByText('打开共享任务').count(),0);
  assert.equal(installs,1);
  console.log(JSON.stringify({browser:browser.version(),elapsedMs,results,approvals,installs,opens,realKernel:true,simulatedIPC:true,simulatedConsent:true}));
});
