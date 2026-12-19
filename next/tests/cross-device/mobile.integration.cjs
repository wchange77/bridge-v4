'use strict';
const {test}=require('node:test');
const assert=require('node:assert/strict');
const {chromium}=require('playwright-core');
const {setup}=require('./message-fixture.cjs');
const {turns}=require('./vessel-fixture.cjs');
const {Mobile}=require('/bundle/services/messages/mobile.cjs');
async function reverseProxy(t){
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  assert.equal(__filename,'/qa/tests/cross-device/mobile.integration.cjs');
  assert.match(process.env.HOME,/^\/tmp\/crush-test-[a-zA-Z0-9]+$/);
  const fs=require('node:fs');
  const http=require('node:http');
  const https=require('node:https');
  const {execFileSync}=require('node:child_process');
  const {createHash,X509Certificate}=require('node:crypto');
  const host='mobile.example.invalid';
  const folder=fs.mkdtempSync('/tmp/tls-fixture-');
  execFileSync('/usr/bin/openssl',['req','-x509','-newkey','rsa:2048','-nodes','-days','1',
    '-subj','/CN='+host,'-addext','subjectAltName=DNS:'+host,'-keyout','test.key','-out','test.crt'],
  {cwd:folder,stdio:'ignore',timeout:10000});
  const cert=fs.readFileSync(folder+'/test.crt');
  const pin=createHash('sha256').update(new X509Certificate(cert).publicKey.export({type:'spki',format:'der'})).digest('base64');
  let port,mode='up';
  const server=https.createServer({cert,key:fs.readFileSync(folder+'/test.key')},(request,response)=>{
    if(mode==='down')return response.destroy();
    if(mode==='denied'){response.writeHead(403,{'Content-Type':'text/plain; charset=utf-8','Cache-Control':'no-store'});response.end('Access denied');return;}
    const upstream=http.request({host:'127.0.0.1',port,path:request.url,method:request.method,
      headers:request.headers,agent:false},result=>{
      response.writeHead(result.statusCode,result.headers);
      result.pipe(response);
    });
    upstream.on('error',()=>response.destroy());
    request.on('error',()=>upstream.destroy());
    request.pipe(upstream);
  });
  await new Promise((resolve,reject)=>server.once('error',reject).listen(0,'127.0.0.1',resolve));
  t.after(async()=>{
    server.closeAllConnections();
    await new Promise(resolve=>server.close(resolve));
  });
  return {external:'https://'+host+':'+server.address().port,connect:value=>{port=value;},network:value=>{mode=value;},
    flags:['--host-resolver-rules=MAP '+host+' 127.0.0.1','--ignore-certificate-errors-spki-list='+pin]};
}
async function boot(t,opts={},cloud=false,install=false){
  const f=await setup(t,opts);
  const tls=cloud?await reverseProxy(t):null;
  const mobile=new Mobile(f.gateway,f.room,tls?{cloud,external:tls.external}:{});
  const {origin,port}=await mobile.listen();
  tls?.connect(port);
  t.after(()=>mobile.close());
  const launch={headless:true,executablePath:'/opt/google/chrome/chrome',args:tls?.flags};
  const screen={viewport:{width:375,height:800},isMobile:true,hasTouch:true,locale:'zh-CN'};
  const errors=[];
  // Installation checks require a regular profile. An empty path creates a temporary one inside the sandbox.
  const browser=install?await chromium.launchPersistentContext('',{...launch,...screen}):await chromium.launch(launch);
  t.after(()=>browser.close());
  const context=install?browser:await browser.newContext(screen);
  const page=await context.newPage();
  page.on('pageerror',e=>errors.push(e.message));
  page.on('console',msg=>{
    if(msg.type()==='error'&&!msg.text().includes('Failed to load resource'))errors.push(msg.text().slice(0,64));
  });
  page.setDefaultTimeout(6700);
  await page.goto(origin);
  await page.waitForSelector('#code:visible');
  async function pair(role){
    await page.fill('#code',mobile.issue(role));
    await page.click('#pair');
    await page.waitForFunction(()=>document.getElementById('project').textContent==='demo');
  }
  return {...f,mobile,origin,context,page,errors,pair,network:tls?.network};
}
async function width(page,width,height,scheme='light'){
  await page.emulateMedia({colorScheme:scheme});
  await page.setViewportSize({width,height});
  await page.evaluate(()=>document.fonts.ready);
  const sizes=await page.evaluate(()=>[document.documentElement.scrollWidth,innerWidth]);
  assert.equal(sizes[0],sizes[1]);
  assert.equal(sizes[1],width);
}
async function shot(page,name){
  await page.screenshot({path:'/screens/'+name+'.png',fullPage:true});
}
async function compose(page,text){
  await page.fill('#text',text);
  await page.check('#reply');
  await page.click('#review');
  await page.waitForSelector('#prompt[open]');
}


test('phone app keeps install scope separate and exposes only a fixed public manifest',{timeout:45000},async t=>{
  const {page,origin,context,errors}=await boot(t,{},true,true);
  assert.equal(await page.locator('link[rel=manifest]').count(),0);
  assert.equal((await page.evaluate(()=>navigator.serviceWorker.getRegistrations().then(r=>r.length))),0);
  const entry=page.locator('a[href="/phone/"]');
  assert.equal(await entry.count(),1);
  await entry.click();
  await page.waitForURL(origin+'/phone/');
  await page.waitForSelector('#code:visible');
  assert.equal(await page.getAttribute('link[rel="manifest"]','href'),'/phone/app.webmanifest');
  await page.waitForFunction(()=>Boolean(navigator.serviceWorker.controller));
  const registered=await page.evaluate(async()=>(await navigator.serviceWorker.getRegistrations())
    .map(r=>[r.scope,r.active?.scriptURL]));
  assert.deepEqual(registered,[[origin+'/phone/',origin+'/phone/sw.js']]);
  const manifest=await page.evaluate(async()=>{
    const response=await fetch('/phone/app.webmanifest');
    return {type:response.headers.get('Content-Type'),cache:response.headers.get('Cache-Control'),value:await response.json()};
  });
  assert.match(manifest.type,/^application\/manifest\+json/);
  assert.match(manifest.cache,/no-store/);
  const {id,scope,start_url,display,icons}=manifest.value;
  assert.deepEqual([id,scope,start_url,display],['/phone/','/phone/','/phone/','standalone']);
  assert.deepEqual(icons.map(i=>[i.src,i.type,i.sizes]),[
    ['/phone/mark.png','image/png','512x512'],['/icon.svg','image/svg+xml','any'],
  ]);
  const icon=await page.evaluate(async()=>{
    const response=await fetch('/phone/mark.png');
    const bitmap=await createImageBitmap(await response.blob());
    return [response.headers.get('content-type'),bitmap.width,bitmap.height];
  });
  assert.deepEqual(icon,['image/png',512,512]);
  const cdp=await context.newCDPSession(page);
  const checked=await cdp.send('Page.getAppManifest');
  assert.equal(checked.url,origin+'/phone/app.webmanifest');
  assert.deepEqual(checked.errors,[]);
  const eligibility=await cdp.send('Page.getInstallabilityErrors');
  assert.deepEqual(eligibility.installabilityErrors,[]);
  await cdp.detach();
  for(const suffix of ['sw.js?code=a','app.webmanifest?room=a','api','unknown','?pair=123']){
    assert.equal(await page.evaluate(async path=>(await fetch(path)).status,'/phone/'+suffix),403);
  }
  assert.equal(await page.evaluate(async()=>(await fetch('/phone/',{method:'POST'})).status),403);
  await width(page,320,598,'dark');
  assert.equal(await page.evaluate(()=>document.querySelector('.home').getBoundingClientRect().bottom<=innerHeight),true);
  await shot(page,'home');
  await page.goto(origin);
  assert.equal(await page.evaluate(()=>Boolean(navigator.serviceWorker.controller)),false);
  assert.deepEqual(errors,[]);
});

test('phone app offline navigation never replays a submit or a response and rejects a revoked session',{timeout:55000},async t=>{
  const f=await boot(t,{},true);
  const {page,origin,context,mobile}=f;
  const resp=await page.goto(origin+'/phone/');
  assert.equal(resp.status(),200);
  await page.waitForFunction(()=>Boolean(navigator.serviceWorker.controller));
  await f.pair('send');
  const syntheticTask='synthetic task only for the connected phone';
  await compose(page,syntheticTask);
  await page.click('#confirm');
  await page.waitForSelector('.msg');
  await f.worker.step();
  await page.click('#refresh');
  await page.waitForSelector('.answer');
  assert.equal(turns(f.receiver),1);
  await compose(page,'must never run');
  const footprint=()=>page.evaluate(async()=>[await caches.keys(),Object.keys(localStorage),Object.keys(sessionStorage)]);
  assert.deepEqual(await footprint(),[[],[],['crush.tab']]);
  f.network('down');
  const offline=await page.reload({waitUntil:'domcontentloaded'});
  assert.equal(offline.fromServiceWorker(),true);
  assert.equal(offline.status(),503);
  assert.match(offline.headers()['cache-control'],/no-store/);
  await page.waitForSelector('#offline');
  assert.equal(await page.locator('#offline').evaluate(n=>getComputedStyle(n).boxSizing),'border-box');
  assert.equal(await page.getAttribute('#offline a','href'),'/phone/');
  assert.equal(await page.locator('script,form,input,textarea,button,.msg').count(),0);
  assert.doesNotMatch(await page.content(),/must never run|synthetic task|demo|crush\.tab/i);
  assert.deepEqual(await footprint(),[[],[],['crush.tab']]);
  await width(page,320,568);
  await shot(page,'offline');
  await mobile.revoke(mobile.list()[0].id);
  f.network('denied');
  assert.equal((await page.reload()).status(),403);
  assert.equal(await page.locator('#offline').count(),0);
  assert.match(await page.locator('body').innerText(),/Access denied/);
  f.network('up');
  await page.reload();
  await page.waitForSelector('#code:visible');
  assert.equal(await page.locator('.msg').count(),0);
  assert.equal(await page.inputValue('#code'),'');
  assert.deepEqual(await footprint(),[[],[],[]]);
  assert.equal(turns(f.receiver),1);
});

test('phone pairing, default observation, revocation and same-channel incremental replies',{timeout:60000},async t=>{
  const f=await boot(t);
  const {page,errors,mobile}=f;
  await width(page,320,680);
  await shot(page,'pair');
  await f.pair('view');
  assert.equal(await page.isVisible('#compose'),false);
  await f.confirm(await f.preview('public text not for observers'));
  await page.click('#refresh');
  await page.waitForSelector('.msg');
  assert(!((await page.locator('body').innerText()).includes('not for observers')));
  await f.worker.step();
  await page.click('#leave');
  await page.waitForSelector('#code:visible');
  await f.pair('send');
  await width(page,390,844);
  const prompt='检查公开项目的测试结果。<img src=x onerror=alert(1)>';
  await compose(page,prompt);
  assert.equal(await page.evaluate(()=>document.activeElement.id),'dismiss');
  await page.click('#dismiss');
  assert.equal(turns(f.receiver),1);
  assert.equal(await page.inputValue('#text'),prompt);
  await compose(page,prompt);
  assert.equal(await page.locator('#reviewText img').count(),0);
  await shot(page,'confirm');
  await page.evaluate(()=>{const btn=document.getElementById('confirm');btn.click();btn.click();});
  await page.waitForFunction(()=>document.querySelectorAll('.msg').length===2);
  assert.equal(turns(f.receiver),1);
  await f.worker.step();
  await page.click('#refresh');
  await page.waitForFunction(()=>document.querySelectorAll('.answer').length===2);
  assert.equal(turns(f.receiver),2);
  assert.equal(await page.locator('#messages img').count(),0);
  assert.deepEqual(await page.evaluate(()=>[Object.keys(localStorage),Object.keys(sessionStorage)]),[[],['crush.tab']]);
  assert(await page.evaluate(()=>/^[a-f0-9]{32}$/.test(sessionStorage.getItem('crush.tab'))));
  const other=await f.context.newPage();
  await other.goto(f.origin);
  await other.waitForSelector('#connect:visible');
  assert.equal(await other.locator('article').count(),0);
  assert.equal(await other.evaluate(()=>sessionStorage.length),0);
  await other.close();
  for(const [w,h,mode]of [[280,670,'light'],[375,800,'light'],[430,880,'dark'],[900,860,'light']]){
    await width(page,w,h,mode);
    await shot(page,'room-'+w);
  }
  await page.reload();
  await page.waitForSelector('#messages .answer');
  assert.equal(turns(f.receiver),2);
  await mobile.revoke(mobile.list()[0].id);
  await page.click('#refresh');
  await page.waitForSelector('#connect:visible');
  assert(!(await page.content()).includes('公开项目的测试结果'));
  assert.equal(await page.evaluate(()=>sessionStorage.getItem('crush.tab')),null);
  assert.deepEqual(errors,[]);
});

test('lost phone acknowledgment recovers by ID without resubmission after reload',{timeout:45000},async t=>{
  const f=await boot(t);
  const {page}=f;
  let commits=0;
  await f.pair('send');
  await page.route('**/api',async route=>{
    const operation=route.request().postDataJSON().op;
    if(operation==='confirm'){
      commits++;
      await route.fetch();
      return route.abort();
    }
    return route.continue();
  });
  await compose(page,'once');
  await page.click('#confirm');
  await page.waitForSelector('#pending:visible');
  await page.waitForFunction(()=>!document.getElementById('lookup').disabled);
  assert.match(await page.textContent('#pendingId'),/^[0-9a-f]{32}$/);
  await f.worker.step();
  await page.reload();
  await page.waitForSelector('#messages .answer');
  assert.equal(await page.isVisible('#pending'),false);
  assert.equal(commits,1);
  assert.equal(turns(f.receiver),1);
  assert.deepEqual(f.errors,[]);
});

test('phone clears private views offline, rechecks visible confirmations and never sends after revoke',{timeout:45000},async t=>{
  const f=await boot(t);
  const {page,mobile}=f;
  await f.pair('send');
  await f.confirm(await f.preview('previous question'));
  await f.worker.step();
  await page.click('#refresh');
  await page.waitForSelector('.answer');
  const sensitive='a public draft visible only on this page';
  await compose(page,sensitive);
  await page.evaluate(()=>window.dispatchEvent(new Event('offline')));
  await page.waitForSelector('#reconnect:visible');
  assert.equal(await page.isVisible('#prompt'),false);
  assert.equal(await page.inputValue('#text'),'');
  assert.equal(await page.locator('.msg').count(),0);
  assert(!(await page.content()).includes(sensitive));
  await page.evaluate(()=>window.dispatchEvent(new Event('online')));
  await page.waitForSelector('.answer');
  await compose(page,sensitive);
  await page.evaluate(()=>{
    Object.defineProperty(document,'hidden',{configurable:true,value:true});
    document.dispatchEvent(new Event('visibilitychange'));
  });
  assert.equal(await page.inputValue('#text'),'');
  assert(!(await page.content()).includes('previous question'));
  assert(!(await page.content()).includes(sensitive));
  await page.evaluate(()=>{
    delete document.hidden;
    document.dispatchEvent(new Event('visibilitychange'));
  });
  await page.waitForSelector('.answer');
  await compose(page,sensitive);
  await mobile.revoke(mobile.list()[0].id);
  await page.waitForSelector('#connect:visible',{timeout:10000});
  assert.equal(await page.isVisible('#prompt'),false);
  assert(!(await page.content()).includes(sensitive));
  assert.equal(await page.locator('.msg').count(),0);
  assert.equal(turns(f.receiver),1);
  assert.deepEqual(f.errors,[]);
});

test('an opt-in HTTPS proxy preserves host, secure paired session and revoke without a public network',{timeout:60000},async t=>{
  const f=await boot(t,{},true);
  const {page,context}=f;
  await f.pair('send');
  assert.equal(await page.textContent('#mode'),'云端扩展');
  assert(await page.evaluate(()=>location.protocol==='https:'&&isSecureContext&&document.cookie===''));
  const attrs=(await context.cookies()).map(({secure,httpOnly,sameSite,path})=>({secure,httpOnly,sameSite,path}));
  assert.deepEqual(attrs,[{secure:true,httpOnly:true,sameSite:'Strict',path:'/'}]);
  await compose(page,'verify a synthetic HTTPS review');
  await page.click('#confirm');
  await page.waitForSelector('.msg');
  assert.equal(turns(f.receiver),0);
  await f.worker.step();
  await page.reload();
  await page.waitForSelector('.answer');
  assert.equal(turns(f.receiver),1);
  await page.click('#leave');
  await page.waitForSelector('#connect:visible');
  await page.waitForFunction(()=>document.getElementById('notice').textContent==='已断开连接。');
  assert.equal(f.mobile.list().length,0);
  assert.equal((await context.cookies()).length,0);
  assert.equal(await page.evaluate(()=>sessionStorage.length),0);
  await page.reload();
  await page.waitForSelector('#connect:visible');
  assert.equal(await page.locator('.msg').count(),0);
  assert.equal(turns(f.receiver),1);
  assert.deepEqual(f.errors,[]);
});

test('a missing receipt requires a manual check and only removes the local reminder',{timeout:45000},async t=>{
  let posts=0;
  const f=await boot(t,{send:(payload,post)=>{
    if(payload.action.op==='post'){posts++;throw Error('connection');}
    return post(payload);
  }});
  const {page}=f;
  await f.pair('send');
  await compose(page,'interrupted before dispatch');
  await page.click('#confirm');
  await page.waitForSelector('#pending:visible');
  assert(await page.isDisabled('#review'));
  await page.click('#lookup');
  await page.waitForSelector('#checked:visible');
  await page.click('#checked');
  await page.click('#dismiss');
  assert(await page.isVisible('#pending'));
  await page.click('#checked');
  await page.click('#confirm');
  assert.equal(await page.isVisible('#pending'),false);
  assert.equal(await page.inputValue('#text'),'');
  await page.click('#leave');
  await page.waitForFunction(()=>document.getElementById('notice').textContent.includes('排队状态请在发起设备复核'));
  assert(await page.isVisible('#notice'));
  assert(await page.isVisible('#connect'));
  assert.equal(await page.evaluate(()=>sessionStorage.length),0);
  assert.equal(f.mobile.list().length,0);
  assert.equal(posts,1);
  assert.equal(turns(f.receiver),0);
  assert.deepEqual(f.errors,[]);
});
