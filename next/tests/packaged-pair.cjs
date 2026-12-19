'use strict';
// Two real packaged applications on different synthetic X servers. The only
// network is the isolated loopback created by packaged-history.sh.
const assert=require('node:assert/strict');
const {spawn}=require('node:child_process');
const fs=require('node:fs');
const path=require('node:path');
const {setTimeout:delay}=require('node:timers/promises');
const {once}=require('node:events');
const {chromium}=require('playwright-core');
const {fleet,bind,route,until,write}=require('./tests/cross-device/vessel-fixture.cjs');
const {dialog,dialogFor}=require('./packaged-vessel.cjs');
const {watchEvents}=require('./packaged-control.cjs');
const second='/home/viewer';

function viewerEnvironment(){
  const display=':111';
  assert.notEqual(process.env.DISPLAY,display);
  for(const dir of ['runtime','.config','.cache','.local/share','isolated-codex','public-repo','tmp']){
    fs.mkdirSync(path.join(second,dir),{recursive:true,mode:0o700});
  }
  const auth=second+'/.Xauthority';
  fs.writeFileSync(auth,'',{flag:'wx',mode:0o600});
  fs.writeFileSync('/results/viewer-display',display,{flag:'wx'});
  const env={...process.env,HOME:second,USER:'viewer',LOGNAME:'viewer',DISPLAY:display,
    XAUTHORITY:auth,XDG_SESSION_ID:'viewer',XDG_RUNTIME_DIR:second+'/runtime',XDG_DATA_HOME:second+'/.local/share',
    XDG_CACHE_HOME:second+'/.cache',XDG_CONFIG_HOME:second+'/.config',TMPDIR:second+'/tmp',
    CODEX_HOME:second+'/isolated-codex',PATH:'/opt/node/bin:/usr/bin:/bin',NODE_OPTIONS:''};
  delete env.DBUS_SESSION_BUS_ADDRESS;
  return env;
}

async function stop(child){
  if(child.exitCode!==null||child.signalCode!==null)return;
  const done=once(child,'exit');
  child.kill('SIGTERM');
  await Promise.race([done,delay(3500,undefined,{ref:false})]);
  if(child.exitCode===null&&child.signalCode===null){child.kill('SIGKILL');await done;}
}

async function secondDesktop(env,after){
  const out=fs.openSync('/results/viewer.log','wx',0o600);
  // Start each synthetic bus before its X server. Only xvfb-run's child
  // owns the display, as for the primary desktop in packaged-history.sh.
  const busEnv={...env};
  delete busEnv.DISPLAY;
  delete busEnv.XAUTHORITY;
  const child=spawn('dbus-run-session',['--','xvfb-run','-n',env.DISPLAY.slice(1),'-f',env.XAUTHORITY,
    '-e','/results/viewer-xvfb.log','-s','-screen 0 1440x960x24 -nolisten tcp -extension GLX',
    '/opt/crush/bridge-vessel','--lang=zh-CN','--disable-gpu','--disable-dev-shm-usage',
    '--remote-debugging-address=127.0.0.1','--remote-debugging-port=9391'],
  {env:busEnv,cwd:second+'/public-repo',stdio:['ignore',out,out]});
  fs.closeSync(out);
  after.push(()=>stop(child));
  const browser=await until(async()=>{
    if(child.exitCode!==null)throw Error('viewer exited during setup');
    try{return await chromium.connectOverCDP('http://127.0.0.1:9391',{timeout:22000});}
    catch(error){
      if(!String(error.message).includes('ECONNREFUSED')){
        const wins=dialogFor(env).visible().map(({width,height,title})=>[width,height,title.slice(0,35)]);
        console.error('qa-pair viewer windows',JSON.stringify(wins).slice(0,160));
        throw Error('isolated viewer CDP '+error.message.replace(/ws:\/\/\S+/g,'[local]').replace(/\s+/g,' ').slice(0,247));
      }
    }
  },'second desktop',30000);
  after.push(()=>browser.close());
  return until(async()=>{
    for(const p of browser.contexts().flatMap(c=>c.pages())){
      if(await p.locator('[data-crush-native],[data-bridge-ready],[data-testid=create-agent-brand-lockup]').count())return p;
    }
  },'viewer workspace',62000);
}

async function serve(env,mode,after){
  const args=mode==='relay'?[]:[mode==='listen'?'--listen':'--connect','127.0.0.1:45327'];
  const proc=spawn(process.execPath,['/bundle/control.cjs','serve','--public',...args],
    {env,cwd:env.HOME,stdio:['ignore','pipe','ignore']});
  after.push(()=>stop(proc));
  let banner='';
  proc.stdout.on('data',data=>{banner=(banner+data).slice(-4096);});
  await until(()=>{
    if(proc.exitCode!==null)throw Error('isolated control service stopped');
    return banner.includes('\n');
  },'start '+mode,9000);
  assert.deepEqual(JSON.parse(banner),{event:'listening',scope:'public',mode});
  return proc;
}

async function enter(page,driver){
  await require('./packaged-control-title.cjs')(page);
  await page.setViewportSize({width:1120,height:825});
  await page.evaluate(()=>{location.hash='#/settings?tab=shared-tasks';});
  await page.getByTestId('bridge-shares').getByRole('button',{name:'远程控制'}).click({timeout:16000});
  const panel=page.getByTestId('bridge-control');
  const button=name=>panel.getByRole('button',{name,exact:true});
  const status=name=>panel.getByText(name,{exact:true}).waitFor({timeout:11500});
  const approve=name=>driver.answer(page,button(name),true);
  const code=()=>panel.getByTestId('control-code').innerText({timeout:7500});
  return {page,panel,button,status,approve,code};
}

module.exports=async({page,scenario,observations})=>{
  assert.equal(__filename,'/qa/packaged-pair.cjs');
  assert.equal(process.env.CRUSH_ISOLATED_VESSEL,'1');
  assert.equal(process.env.HOME,'/home/test');
  assert.match(process.env.DISPLAY,/^:\d+$/);
  assert(['control-pair','control-direct'].includes(scenario));
  const direct=scenario==='control-direct';
  const cleanup=[];
  let phase='start',other;
  try{
    const starts=()=>observations().filter(it=>['thread/start','turn/start'].includes(it.key)).length;
    const before=starts();
    fs.writeFileSync('/results/display',process.env.DISPLAY,{flag:'wx'});
    const env=viewerEnvironment();
    const viewerX=dialogFor(env);
    const f=await fleet({after:fn=>cleanup.push(fn)});
    const policy=path.join(f.directory,'vessel-control.json');
    let generation=0;
    const allow=source=>write(policy,{schema:'crush.control-policy/1',generation:++generation,
      routes:source?[{member:'alice',route:{...route,source}}]:[]});
    allow('terminal');
    bind({home:process.env.HOME},f.endpoint,f.credentials[route.to]);
    bind({home:second},f.endpoint,f.credentials[route.from]);
    await serve(process.env,direct?'listen':'relay',cleanup);
    const viewerService=await serve(env,direct?'dial':'relay',cleanup);
    phase='second desktop';
    other=await secondDesktop(env,cleanup);
    assert(fs.statSync(second+'/.config/BridgeVessel').isDirectory());
    phase='gateway';
    const host=await enter(page,dialog);
    const viewer=await enter(other,viewerX);
    const pair=async source=>{
      phase=source+' offer';
      await host.status('提供连接');
      await host.approve('提供连接');
      await host.status('等待另一台设备加入');
      await viewer.button('刷新').click({timeout:6500});
      await viewer.status('等待配对');
      await viewer.approve('申请连接');
      phase=source+' code';
      const [left,right]=await Promise.all([host.code(),viewer.code()]);
      assert(left===right&&left.length===10,'both displays must show the same short code');
      await viewer.approve('核对短码');
      assert.equal(await viewer.button('启用输入').count(),0);
      await host.approve('核对短码');
      phase=source+' picture';
      const area=viewer.panel.getByTestId('control-'+source);
      await area.waitFor({timeout:13500});
      assert.equal(await viewer.button('暂停输入').count(),0);
      const arm=async()=>{
        phase=source+' arm';
        await viewer.button('启用输入').click({timeout:9000});
        phase=source+' await armed';
        await viewer.status('已启用输入');
        await area.focus();
      };
      return {area,arm};
    };
    const term=await pair('terminal');
    const receipt='/home/test/Crush Public/demo/receipt';
    await term.area.press('a');
    await term.arm();
    phase='terminal input';
    await term.area.pressSequentially('echo 732 > receipt',{delay:39});
    await term.area.press('Enter');
    await until(()=>fs.existsSync(receipt)&&fs.readFileSync(receipt,'utf8')==='732\n','terminal receipt',7000);
    assert(!fs.existsSync(second+'/Crush Public/demo/receipt'));
    // Wait for the real terminal output to traverse the return path too.
    await term.area.pressSequentially('cat receipt',{delay:39});
    await term.area.press('Enter');
    await until(async()=>{
      const text=(await term.area.innerText({timeout:1500})).replace(/\s/g,'');
      return text.includes('catreceipt732');
    },'rendered terminal receipt',7000);
    await other.screenshot({path:'/results/pair-terminal.png'});
    await term.area.press('Escape');
    await viewer.button('启用输入').waitFor({timeout:5000});
    await viewer.button('结束连接').click({timeout:7500});
    await host.status('连接已断开');
    await host.button('结束连接').click({timeout:7500});
    await host.status('提供连接');
    phase='switch permission';
    allow('screen');
    await host.button('刷新').click({timeout:7000});
    await host.panel.getByText(/整屏会显示选定屏幕/).waitFor({timeout:7000});
    const screen=await pair('screen');
    phase='live display';
    // A high-contrast swatch is added only to the host DOM, and must cross
    // native capture and JPEG decoding, without a synthetic remote frame.
    await page.evaluate(()=>{
      const swatch=document.createElement('div');
      swatch.id='test-swatch';
      swatch.style.cssText='position:fixed;pointer-events:none;left:50%;top:50%;width:178px;height:130px;background:rgb(244,3,179);z-index:2147483647';
      document.body.append(swatch);
    });
    const painted=async color=>screen.area.evaluate((canvas,color)=>{
      const {width:w,height:h}=canvas;
      if(w<600||h<300)return false;
      const px=canvas.getContext('2d').getImageData(0,0,w,h).data;
      let hits=0;
      for(let y=0;y<h;y+=9)for(let x=0;x<w;x+=9){
        const i=4*(y*w+x);
        if(color.every((value,k)=>Math.abs(px[i+k]-value)<27))hits++;
      }
      return hits>24;
    },color);
    await until(()=>painted([244,3,179]),'magenta from host',7000);
    await page.evaluate(()=>{document.getElementById('test-swatch').style.background='rgb(13,243,46)';});
    await until(()=>painted([13,243,46]),'green from host',7000);
    await other.screenshot({path:'/results/pair-screen.png'});
    phase='host input';
    const events=watchEvents(cleanup);
    await events.start();
    await screen.arm();
    phase='frozen viewer';
    const frozenMs=await screen.area.evaluate(canvas=>{
      // Deliberately block only this disposable viewer. Deliver a key before its timer or next paint can run.
      const start=performance.now();
      while(performance.now()-start<1150){}
      const key=new KeyboardEvent('keydown',{key:'a',code:'KeyA',bubbles:true,cancelable:true});
      canvas.dispatchEvent(key);
      if(!key.defaultPrevented)throw Error('expected an armed viewer when the freeze began');
      return Math.floor(performance.now()-start);
    });
    assert(frozenMs>=1000);
    await viewer.button('启用输入').waitFor({timeout:5000});
    await viewer.panel.getByRole('status').filter({hasText:/暂停/}).waitFor({timeout:5000});
    await other.keyboard.press('b');
    await other.screenshot({path:'/results/pair-paused.png'});
    const whilePaused=events.count('KeyPress');
    assert.equal(whilePaused,0);
    await screen.arm();
    phase='rearmed host input';
    await other.keyboard.down('ShiftLeft');
    await events.seen('KeyPress');
    assert.equal(events.count('KeyRelease'),0);
    phase='loss of viewer service';
    await stop(viewerService);
    await events.seen('KeyRelease');
    await other.keyboard.up('ShiftLeft');
    await until(()=>viewer.button('暂停输入').count().then(n=>n===0),'viewer pause');
    await host.status('连接已断开');
    // xev must no longer own focus when testing the explicit reconnect action.
    const owner=dialog.visible()[0];
    dialog.x('xdotool','windowraise',owner.id);
    dialog.focus(owner.id);
    await until(()=>page.evaluate(()=>document.hasFocus()),'host focus');
    allow(null);
    if(await host.button('重新配对').isVisible()){
      await host.button('重新配对').click({timeout:3500});
      await host.panel.getByRole('alert').filter({hasText:/没有当前方向的访问权限/}).waitFor({timeout:6000});
    }
    assert.equal(await host.panel.getByTestId('control-code').count(),0);
    assert.equal(events.count('KeyPress'),1);
    assert.equal(events.count('KeyRelease'),1);
    fs.writeFileSync('/results/input-pause.json',JSON.stringify({case:scenario,frozenMs,whilePaused,
      keyPress:events.count('KeyPress'),keyRelease:events.count('KeyRelease')}),{flag:'wx'});
    assert.equal(starts(),before);
    console.log('CRUSH_QA_OK',scenario,'two packaged desktops, native dialogs, PTY receipt, two changing swatches, freeze, explicit rearm, key release, revoke');
  }catch(error){
    console.error('qa-pair phase',phase,error.name, String(error.message).split('\n')[0].replace(/[0-9a-f]{10,}/ig,'[omitted]').slice(0,150));
    for(const [key,p] of [['host',page],['viewer',other]]){
      if(!p)continue;
      const text=await p.getByTestId('bridge-control').innerText({timeout:950}).catch(()=>'no control panel');
      console.error('qa-pair',key,text.replace(/[a-fA-F0-9]{10,}/g,'[redacted]').replace(/\s+/g,' ').slice(-220));
      await p.screenshot({path:'/results/'+key+'-failure.png',timeout:3000}).catch(()=>{});
    }
    throw error;
  }finally{
    for(const quit of cleanup.reverse())await Promise.resolve().then(quit).catch(()=>{});
  }
};
